use super::redact;
use anyhow::{anyhow, ensure, Context, Result};
use dom_query::Document;
use reqwest::{header, Client, ClientBuilder, Response, StatusCode, Url};
use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};

const BING: &str = "https://www.bing.com/search";
const DUCKDUCKGO: &str = "https://html.duckduckgo.com/html/";
const MAX_BYTES: usize = 512 * 1024;
const MAX_CHARS: usize = 12_000;
const MAX_REDIRECTS: usize = 5;

struct SearchResult {
    title: String,
    url: Url,
    snippet: String,
}

pub(super) async fn search(query: &str, max_results: Option<usize>) -> Result<String> {
    let query = redact(query.trim());
    ensure!(!query.is_empty(), "请输入搜索词。");
    let limit = max_results.unwrap_or(5).clamp(1, 8);
    let client = client_builder().build()?;
    let mut bing = Url::parse(BING)?;
    bing.query_pairs_mut()
        .append_pair("q", &query)
        .append_pair("format", "rss");
    let mut duckduckgo = Url::parse(DUCKDUCKGO)?;
    duckduckgo.query_pairs_mut().append_pair("q", &query);

    let results = tokio::time::timeout(Duration::from_secs(12), async {
        let primary = tokio::time::timeout(Duration::from_secs(6), async {
            let xml =
                search_document(&client, bing, "application/rss+xml, application/xml").await?;
            parse_bing(&xml, limit)
        })
        .await;
        if let Ok(Ok(results)) = primary {
            if !results.is_empty() {
                return Ok(results);
            }
        }
        let html = search_document(&client, duckduckgo, "text/html").await?;
        parse_duckduckgo(&html, limit)
    })
    .await
    .context("网页搜索超时。")??;

    if results.is_empty() {
        return Ok("未找到可用的公开网页搜索结果。".into());
    }
    let text = results
        .into_iter()
        .enumerate()
        .map(|(index, result)| {
            format!(
                "{}. {}\n{}\n{}",
                index + 1,
                result.title,
                result.url,
                result.snippet
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    Ok(redact(&text))
}

async fn search_document(client: &Client, url: Url, accept: &'static str) -> Result<String> {
    let response = client
        .get(url)
        .header(header::ACCEPT, accept)
        .send()
        .await
        .map_err(|_| anyhow!("无法连接公开搜索服务。"))?;
    limited_text(response).await
}

#[derive(Clone, Copy)]
pub(super) enum WebAccessMode { Public, Full }

impl From<super::Permission> for WebAccessMode {
    fn from(value: super::Permission) -> Self {
        match value {
            super::Permission::Full => Self::Full,
            _ => Self::Public,
        }
    }
}

pub(super) async fn fetch(input: &str, mode: WebAccessMode) -> Result<String> {
    fetch_with_client(input, mode, &client_builder().build()?).await
}

async fn fetch_with_client(input: &str, mode: WebAccessMode, client: &Client) -> Result<String> {
    let mut url = Url::parse(input.trim()).map_err(|_| anyhow!("请输入有效的公开网页地址。"))?;
    url.set_fragment(None);
    tokio::time::timeout(Duration::from_secs(15), async {
        for redirect in 0..=MAX_REDIRECTS {
            validate_url(&url, mode)?;
            let response = client
                .get(url.clone())
                .header(
                    header::ACCEPT,
                    "text/html, application/xhtml+xml, text/plain, text/markdown;q=0.9",
                )
                .send()
                .await
                .map_err(|_| anyhow!("无法连接公开网页。"))?;
            if response.status().is_redirection() {
                ensure!(redirect < MAX_REDIRECTS, "网页重定向次数过多。");
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .context("网页重定向地址无效。")?;
                url = url
                    .join(location)
                    .map_err(|_| anyhow!("网页重定向地址无效。"))?;
                url.set_fragment(None);
                continue;
            }
            ensure!(
                response.status() == StatusCode::OK,
                "网页服务返回 HTTP {}。",
                response.status().as_u16()
            );
            let kind = response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            ensure!(
                kind.is_empty()
                    || kind.starts_with("text/")
                    || matches!(
                        kind.as_str(),
                        "application/xhtml+xml" | "application/xml" | "application/json"
                    ),
                "仅支持读取 HTML 或文本网页。"
            );
            let body = limited_text(response).await?;
            let text = if kind.is_empty()
                || matches!(kind.as_str(), "text/html" | "application/xhtml+xml")
            {
                visible_text(&body)?
            } else {
                body
            };
            let text: String = redact(text.trim()).chars().take(MAX_CHARS).collect();
            ensure!(!text.is_empty(), "网页没有可读取的正文。");
            return Ok(format!("Source: {}\n\n{text}", redact(url.as_str())));
        }
        unreachable!("redirect limit checked above")
    })
    .await
    .context("网页读取超时。")?
}

fn client_builder() -> ClientBuilder {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .user_agent(concat!("PortCanvas/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
}

fn validate_url(url: &Url, mode: WebAccessMode) -> Result<()> {
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none(),
        "仅支持无凭据的 HTTP 或 HTTPS 网页地址。"
    );
    let host = url.host_str().context("网页地址缺少主机。")?;
    if matches!(mode, WebAccessMode::Full) {
        return Ok(());
    }
    ensure!(
        matches!((url.scheme(), url.port_or_known_default()), ("http", Some(80)) | ("https", Some(443))),
        "仅支持无凭据的标准 HTTP 或 HTTPS 网页地址。"
    );
    if let Ok(address) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        ensure!(public_ip(address), "联网工具仅可访问公开网络地址。");
    } else {
        let host = host.trim_end_matches('.');
        ensure!(
            host.contains('.') && !host.ends_with(".localhost") && !host.ends_with(".local")
                && host != "home.arpa" && !host.ends_with(".home.arpa"),
            "联网工具仅可访问公开网络地址。"
        );
    }
    // Validate the URL host, not the resolver's address. System DNS and proxies may
    // deliberately route a public name through a local accelerator or a TUN Fake-IP.
    Ok(())
}

fn public_ip(address: IpAddr) -> bool {
    let ipv4 = match address {
        IpAddr::V4(address) => address,
        IpAddr::V6(address) => {
            if let Some(mapped) = address.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(mapped));
            }
            let [first, second, ..] = address.segments();
            // Global unicast, excluding special-purpose, documentation and 6to4 ranges.
            return (0x2000..=0x3fff).contains(&first)
                && !(first == 0x2001 && (second < 0x0200 || second == 0x0db8))
                && first != 0x2002
                && first != 0x3fff;
        }
    };
    public_ipv4(ipv4)
}

fn public_ipv4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !address.is_private()
        && !address.is_loopback()
        && !address.is_link_local()
        && !matches!(
            (a, b, c),
            (0 | 224..=255, _, _)
                | (100, 64..=127, _)
                | (192, 0, 0 | 2)
                | (192, 88, 99)
                | (198, 18 | 19, _)
                | (198, 51, 100)
                | (203, 0, 113)
        )
}

async fn limited_text(mut response: Response) -> Result<String> {
    ensure!(
        response.status() == StatusCode::OK,
        "网页服务返回 HTTP {}。",
        response.status().as_u16()
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|len| len <= MAX_BYTES as u64),
        "网页响应超过 512 KiB。"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("读取网页响应失败。"))?
    {
        ensure!(
            chunk.len() <= MAX_BYTES - bytes.len(),
            "网页响应超过 512 KiB。"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_bing(xml: &str, limit: usize) -> Result<Vec<SearchResult>> {
    let doc = roxmltree::Document::parse(xml.trim_start_matches('\u{feff}'))
        .map_err(|_| anyhow!("搜索服务未返回有效的 RSS。"))?;
    let mut seen = HashSet::new();
    Ok(doc
        .descendants()
        .filter(|node| node.has_tag_name("item"))
        .filter_map(|item| {
            let field = |name| {
                item.children()
                    .find(|node| node.has_tag_name(name))
                    .and_then(|node| node.text())
            };
            let title = field("title")?;
            let link = Url::parse(field("link")?.trim()).ok()?;
            let snippet =
                visible_text(field("description").unwrap_or_default()).unwrap_or_default();
            search_result(&mut seen, title, link, &snippet)
        })
        .take(limit)
        .collect())
}

fn parse_duckduckgo(html: &str, limit: usize) -> Result<Vec<SearchResult>> {
    let doc = html_document(html)?;
    let base = Url::parse(DUCKDUCKGO)?;
    let mut seen = HashSet::new();
    Ok(doc
        .select(".result")
        .iter()
        .filter_map(|result| {
            let anchor = result.select("a.result__a");
            let link = anchor.attr("href")?;
            let mut url = base.join(&link).ok()?;
            if matches!(
                url.host_str(),
                Some("duckduckgo.com" | "html.duckduckgo.com")
            ) && url.path() == "/l/"
            {
                let destination = url
                    .query_pairs()
                    .find(|(key, _)| key == "uddg")?
                    .1
                    .into_owned();
                url = Url::parse(&destination).ok()?;
            }
            search_result(
                &mut seen,
                &anchor.text(),
                url,
                &result.select(".result__snippet").text(),
            )
        })
        .take(limit)
        .collect())
}

fn search_result(
    seen: &mut HashSet<Url>,
    title: &str,
    mut url: Url,
    snippet: &str,
) -> Option<SearchResult> {
    validate_url(&url, WebAccessMode::Public).ok()?;
    url.set_fragment(None);
    let title = single_line(title, 200);
    (!title.is_empty() && seen.insert(url.clone())).then(|| SearchResult {
        title,
        url,
        snippet: single_line(snippet, 450),
    })
}

fn single_line(text: &str, limit: usize) -> String {
    text.split_whitespace()
        .flat_map(|word| word.chars().chain(std::iter::once(' ')))
        .take(limit)
        .collect::<String>()
        .trim_end()
        .into()
}

fn html_document(html: &str) -> Result<Document> {
    let doc = Document::from(html);
    ensure!(
        doc.select("#challenge-form, #captcha-form, #anomaly-modal, form[action*='anomaly.js'], form[action*='recaptcha']").is_empty(),
        "网页要求人工校验。"
    );
    doc.select("script, style, noscript, template, iframe, [hidden]")
        .remove();
    Ok(doc)
}

fn visible_text(html: &str) -> Result<String> {
    let doc = html_document(html)?;
    let main = doc.select_single("main, [role='main'], article");
    let body = if main.is_empty() {
        doc.select_single("body")
    } else {
        main
    };
    Ok(body.formatted_text().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bing_rss_parses_entities_cdata_and_individual_results() -> Result<()> {
        let xml = r#"<rss><channel><title>Search</title>
            <item><title>A &amp; B</title><link>https://docs.example.org/one?a=1&amp;b=2</link>
            <description><![CDATA[Example <b>description</b>]]></description></item>
            <item><title>Duplicate</title><link>https://docs.example.org/one?a=1&amp;b=2</link></item>
            <item><title>Internal</title><link>http://127.0.0.1/</link></item>
            <item><title>Second</title><link>https://docs.example.org/two</link></item>
        </channel></rss>"#;
        let results = parse_bing(xml, 8)?;
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "A & B");
        assert_eq!(
            results[0].url.as_str(),
            "https://docs.example.org/one?a=1&b=2"
        );
        assert_eq!(results[0].snippet, "Example description");
        assert_eq!(parse_bing(xml, 1)?.len(), 1);
        assert!(parse_bing("<html>unexpected response</html>", 8)?.is_empty());
        Ok(())
    }

    #[test]
    fn duckduckgo_parses_direct_and_wrapped_links_and_reports_captcha() -> Result<()> {
        let html = r#"<div class="result results_links">
            <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.example.org%2Fguide&amp;rut=unused">First <b>guide</b></a>
            <a class="result__snippet">A public &amp; readable page</a></div>
            <div class="result"><a class="result__a" href="https://example.net/docs">Second</a></div>
            <div class="result"><a class="result__a" href="javascript:void(0)">Invalid</a></div>"#;
        let results = parse_duckduckgo(html, 5)?;
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].url.as_str(), "https://docs.example.org/guide");
        assert_eq!(results[0].title, "First guide");
        assert_eq!(results[0].snippet, "A public & readable page");
        assert_eq!(results[1].url.as_str(), "https://example.net/docs");
        assert!(parse_duckduckgo(r#"<form id="challenge-form"></form>"#, 8).is_err());
        Ok(())
    }

    #[test]
    fn extract_visible_text_excludes_scripts_styles_and_hidden_elements() -> Result<()> {
        let html = r#"<HTML><head><style>.hidden-css { display: none }</style></head><body>
            <nav>Navigation outside the article</nav><main><h1>Title &amp; example</h1>
            <p>Visible <strong>body</strong> with &#9728; and text.</p>
            <ScRiPt>secretScript()</ScRiPt><style>secretStyle{}</style><div hidden>secretHidden</div>
            <iframe>secretFrame</iframe></main></body></HTML>"#;
        let text = visible_text(html)?;
        assert!(text.contains("Title & example"));
        assert!(text.contains("Visible body with ☀ and text."));
        assert!(!text.contains("Navigation"));
        assert!(!text.contains("secret"));
        Ok(())
    }

    #[test]
    fn public_address_validation_rejects_local_and_non_web_destinations() -> Result<()> {
        for address in [
            "file:///etc/passwd",
            "ftp://example.org/",
            "http://localhost/",
            "https://api.localhost./",
            "http://device.local/",
            "http://127.1/",
            "http://127.16.10.2/",
            "http://10.0.0.1/",
            "http://172.16.0.1/",
            "http://192.168.0.1/",
            "http://169.254.169.254/",
            "http://100.64.0.1/",
            "http://[::1]/",
            "https://[fe80::1]/",
            "http://[fc00::1]/",
            "http://[::ffff:192.168.1.4]/",
            "https://[2002:c0a8:101::1]/",
            "https://user:password@example.org/",
            "https://example.org:8080/",
        ] {
            assert!(validate_url(&Url::parse(address)?, WebAccessMode::Public).is_err(), "{address}");
        }
        for address in [
            "http://8.8.8.8/",
            "https://example.org/",
            "https://[2606:4700:4700::1111]/",
        ] {
            assert!(validate_url(&Url::parse(address)?, WebAccessMode::Public).is_ok(), "{address}");
        }
        let start = Url::parse("https://example.org/")?;
        assert!(validate_url(&start.join("//127.0.0.1/private")?, WebAccessMode::Public).is_err());
        assert!(validate_url(&start.join("/docs")?, WebAccessMode::Public).is_ok());
        for address in ["http://127.0.0.1:1234/", "http://device.local:8080/", "http://[::1]/"] {
            assert!(validate_url(&Url::parse(address)?, WebAccessMode::Full).is_ok(), "{address}");
        }
        assert!(validate_url(&Url::parse("file:///tmp/file")?, WebAccessMode::Full).is_err());
        assert!(validate_url(&Url::parse("http://user:secret@localhost/")?, WebAccessMode::Full).is_err());
        Ok(())
    }
    #[tokio::test]
    async fn public_proxy_allows_a_public_hostname_but_blocks_redirect_to_literal_loopback() -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let proxy = format!("http://{}", listener.local_addr()?);
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let mut request = [0u8; 2048];
            let n = stream.read(&mut request).await?;
            assert!(String::from_utf8_lossy(&request[..n]).starts_with("GET http://docs.example.org/ "));
            stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
            Ok::<_, std::io::Error>(())
        });
        let client = client_builder().proxy(reqwest::Proxy::all(proxy)?).build()?;
        let error = fetch_with_client("http://docs.example.org/", WebAccessMode::Public, &client).await.unwrap_err();
        assert!(error.to_string().contains("公开网络地址"));
        task.await??;
        Ok(())
    }

    #[tokio::test]
    async fn full_fetches_loopback_on_nonstandard_port() -> Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let mut request = [0u8; 2048];
            let _ = stream.read(&mut request).await?;
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfixture").await?;
            Ok::<_, std::io::Error>(())
        });
        let client = client_builder().no_proxy().build()?;
        let response = fetch_with_client(&url, WebAccessMode::Full, &client).await?;
        assert!(response.ends_with("fixture"));
        task.await??;
        Ok(())
    }

}
