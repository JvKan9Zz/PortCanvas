use crate::{desktop::python, profiles::Profile, session::DeviceManager, ssh::SshConnection};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

pub type OutputSink = Arc<dyn Fn(Vec<u8>) -> Result<()> + Send + Sync>;
pub fn session_name(profile: &Profile, namespace: Option<&str>) -> String {
    let base = profile.terminal_name();
    let base = if let Some(namespace) = namespace {
        let hash = Sha256::digest(format!("{base}:{namespace}").as_bytes());
        format!(
            "wcs-{}",
            hash.iter()
                .take(8)
                .map(|n| format!("{n:02x}"))
                .collect::<String>()
        )
    } else {
        base
    };
    format!("{base}-logs")
}
pub fn session_name_for(profile:&Profile,namespace:Option<&str>,key:&str)->String {
    if key=="main"{session_name(profile,namespace)}else{session_name(profile,Some(&format!("{}:terminal:{key}",namespace.unwrap_or_default())))}
}
fn load_or_create_install_id(file: &std::path::Path) -> Result<String> {
    if let Ok(raw) = std::fs::read_to_string(file) {
        if let Ok(parsed) = uuid::Uuid::parse_str(raw.trim()) {
            return Ok(parsed.hyphenated().to_string());
        }
    }
    let parent = file.parent().context("终端客户端标识目录无效。")?;
    std::fs::create_dir_all(parent)?;
    let generated = uuid::Uuid::new_v4().hyphenated().to_string();
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    use std::io::Write;
    temp.write_all(generated.as_bytes())?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(file) {
        Ok(_) => Ok(generated),
        Err(err) => {
            if let Ok(raw) = std::fs::read_to_string(file) {
                if let Ok(parsed) = uuid::Uuid::parse_str(raw.trim()) {
                    return Ok(parsed.hyphenated().to_string());
                }
            }
            err.file.persist(file).map_err(|e| e.error)?;
            Ok(generated)
        }
    }
}
#[cfg(windows)]
fn os_machine_token() -> String {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let root: Vec<u16> = format!("{}\\", drive.trim_end_matches(['\\', '/']))
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut serial: u32 = 0;
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    let computer = std::env::var("COMPUTERNAME")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let user = std::env::var("USERNAME")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let profile = std::env::var("USERPROFILE")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    format!("win:{computer}:{user}:{profile}:{ok}:{serial:08x}")
}
#[cfg(unix)]
fn os_machine_token() -> String {
    let mut buf = [0u8; 256];
    let host = unsafe {
        if libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) == 0 {
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            String::from_utf8_lossy(&buf[..len])
                .trim()
                .to_ascii_lowercase()
        } else {
            String::new()
        }
    };
    let machine_id = std::fs::read_to_string("/etc/machine-id")
        .or_else(|_| std::fs::read_to_string("/var/lib/dbus/machine-id"))
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let user = std::env::var("USER")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let home = std::env::var("HOME").unwrap_or_default();
    let uid = unsafe { libc::getuid() };
    format!("unix:{host}:{machine_id}:{user}:{home}:{uid}")
}
fn client_namespace_with_host(data_dir: &std::path::Path, host_token: &str) -> Result<String> {
    let install_id = load_or_create_install_id(&data_dir.join("terminal-client.id"))?;
    let host_hash: String = Sha256::digest(host_token.as_bytes())
        .iter()
        .take(8)
        .map(|n| format!("{n:02x}"))
        .collect();
    Ok(format!("client:{host_hash}:{install_id}"))
}
/// Stable per-computer and per-installation namespace so multiple computers on the same LAN
/// connecting to the same device never share or collide on tmux sessions, even when a portable
/// data folder is copied to another machine or settings are imported via migration.
pub fn client_namespace(data_dir: &std::path::Path) -> Result<String> {
    client_namespace_with_host(data_dir, &os_machine_token())
}
pub fn dimensions(cols: u32, rows: u32) -> Result<()> {
    if !(2..=1000).contains(&cols) || !(1..=500).contains(&rows) {
        bail!("终端尺寸无效。");
    }
    Ok(())
}
fn attach_command(name: &str, rows: u32) -> String {
    let pad = rows.saturating_sub(1);
    format!(
        "_h=$(tmux -L wcs-terminal display-message -p -t ={name}:0 '#{{history_size}}' 2>/dev/null || echo 0); \
case \"$_h\" in ''|*[!0-9]*) _h=0 ;; esac; \
if [ \"$_h\" -gt 0 ]; then \
tmux -L wcs-terminal capture-pane -ep -S -2000 -E -1 -t ={name}:0 2>/dev/null || true; \
_i=0; while [ \"$_i\" -lt {pad} ]; do printf '\\n'; _i=$((_i+1)); done; \
fi; \
exec tmux -u -L wcs-terminal -f /dev/null attach-session -t ={name}"
    )
}
pub struct Flow {
    credits: Arc<Semaphore>,
    pending: Mutex<BTreeMap<u64, OwnedSemaphorePermit>>,
    next: AtomicU64,
}
impl Flow {
    fn new() -> Self {
        Self {
            credits: Arc::new(Semaphore::new(256 * 1024)),
            pending: Mutex::new(BTreeMap::new()),
            next: AtomicU64::new(0),
        }
    }
    async fn output(
        &self,
        id: u64,
        bytes: &[u8],
        sink: &OutputSink,
        cancel: &CancellationToken,
    ) -> Result<()> {
        for chunk in bytes.chunks(32768) {
            if chunk.is_empty() {
                continue;
            }
            let permit = tokio::select! {_=cancel.cancelled()=>bail!("终端显示已断开。"),result=tokio::time::timeout(Duration::from_secs(15),self.credits.clone().acquire_many_owned(chunk.len() as u32))=>result.context("终端显示处理超时，远端会话保留，可重新连接。")??};
            let sequence = self.next.fetch_add(1, Ordering::Relaxed) + 1;
            self.pending.lock().unwrap().insert(sequence, permit);
            let mut frame = Vec::with_capacity(16 + chunk.len());
            frame.extend_from_slice(&id.to_le_bytes());
            frame.extend_from_slice(&sequence.to_le_bytes());
            frame.extend_from_slice(chunk);
            sink(frame)?;
        }
        Ok(())
    }
    fn ack(&self, sequence: u64) {
        self.pending.lock().unwrap().remove(&sequence);
    }
    fn clear(&self) {
        self.pending.lock().unwrap().clear();
    }
}
enum Input {
    Text(String),
    Resize(u32, u32),
}
struct Inner {
    id: u64,
    state: Value,
    cancel: CancellationToken,
    tx: Option<mpsc::Sender<Input>>,
    flow: Arc<Flow>,
    pending: Option<watch::Sender<Option<std::result::Result<Value, String>>>>,
    taps: Vec<mpsc::UnboundedSender<Vec<u8>>>,
}
#[derive(Clone)]
pub struct TerminalService {
    inner: Arc<Mutex<Inner>>,
    devices: DeviceManager,
    namespace: Option<String>,
    logs: Option<crate::logs::LogService>,
    key:String,
    device_key:String,
    ids:Arc<AtomicU64>,
    operation:Arc<tokio::sync::Mutex<()>>,
}
impl TerminalService {
    pub fn new(
        devices: DeviceManager,
        namespace: Option<String>,
        logs: Option<crate::logs::LogService>,
        key:String,
        device_key:String,
        ids:Arc<AtomicU64>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                id: 0,
                state: json!({"phase":"disconnected","id":0,"key":key,"deviceKey":device_key,"message":"连接设备后可打开终端。"}),
                cancel: CancellationToken::new(),
                tx: None,
                flow: Arc::new(Flow::new()),
                pending: None,
                taps: Vec::new(),
            })),
            devices,
            namespace,
            logs, key, device_key, ids, operation:Arc::new(tokio::sync::Mutex::new(())),
        }
    }
    pub fn snapshot(&self) -> Value {
        self.inner.lock().unwrap().state.clone()
    }
    pub fn subscribe_output(&self) -> mpsc::UnboundedReceiver<Vec<u8>> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.inner.lock().unwrap().taps.push(tx);
        rx
    }
    fn fanout(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if inner.taps.is_empty() {
            return;
        }
        inner.taps.retain(|tx| tx.send(bytes.to_vec()).is_ok());
    }
    pub fn key(&self)->&str {&self.key}
    pub fn name(&self, profile: &Profile) -> String {
        session_name_for(profile, self.namespace.as_deref(),&self.key)
    }
    fn emit(&self, state: Value) {
        (self.devices.events)("terminal-state", state);
    }
    pub fn stop(&self) {
        let state = {
            let mut inner = self.inner.lock().unwrap();
            inner.cancel.cancel();
            inner.id = self.ids.fetch_add(1,Ordering::SeqCst)+1;
            inner.tx = None;
            inner.flow.clear();
            if let Some(pending) = inner.pending.take() {
                pending.send_replace(Some(Err("终端连接已取消。".into())));
            }
            inner.state = json!({"phase":"disconnected","key":self.key,"deviceKey":self.device_key,"id":inner.id,"generation":self.devices.generation(),"message":"终端已断开，远端会话保留。"});
            inner.state.clone()
        };
        self.emit(state);
    }
    pub async fn start(&self, cols: u32, rows: u32, sink: OutputSink) -> Result<Value> {
        let _operation=self.operation.lock().await;
        dimensions(cols, rows)?;
        let (generation, connection) = self.devices.connection_with_generation()?;
        anyhow::ensure!(connection.profile.terminal_name()==self.device_key,"设备连接已变化。");
        let (mut receiver, owner) = {
            let mut inner = self.inner.lock().unwrap();
            if inner.state["phase"] == "connected"
                && !inner.cancel.is_cancelled()
                && inner.state["generation"] == generation
            {
                return Ok(inner.state.clone());
            }
            if let Some(pending) = &inner.pending {
                (pending.subscribe(), None)
            } else {
                inner.cancel.cancel();
                inner.id = self.ids.fetch_add(1,Ordering::SeqCst)+1;
                let id = inner.id;
                let cancel = connection.cancel.child_token();
                let flow = Arc::new(Flow::new());
                let (tx, rx) = mpsc::channel(64);
                let (pending, receiver) = watch::channel(None);
                inner.pending = Some(pending);
                inner.cancel = cancel.clone();
                inner.flow = flow.clone();
                inner.tx = Some(tx);
                inner.state = json!({"phase":"connecting","key":self.key,"deviceKey":self.device_key,"id":id,"generation":generation,"session":self.name(&connection.profile),"message":"正在恢复远端终端…"});
                (receiver, Some((id, cancel, flow, rx, inner.state.clone())))
            }
        };
        if let Some((id, cancel, flow, rx, state)) = owner {
            self.emit(state);
            let service = self.clone();
            tokio::spawn(async move {
                let result = service
                    .run(
                        connection,
                        generation,
                        id,
                        cols,
                        rows,
                        cancel.clone(),
                        flow,
                        rx,
                        sink,
                    )
                    .await;
                service.finished(id, result, cancel.is_cancelled());
            });
        }
        loop {
            let result = { receiver.borrow().clone() };
            if let Some(result) = result {
                return result.map_err(anyhow::Error::msg);
            }
            receiver.changed().await.context("终端准备通道已关闭。")?;
        }
    }
    fn connected(&self, id: u64, generation: u64) -> Result<()> {
        let state = {
            let mut inner = self.inner.lock().unwrap();
            if inner.id != id
                || inner.cancel.is_cancelled()
                || generation != self.devices.generation()
            {
                bail!("终端连接已取消。");
            }
            inner.state["phase"] = json!("connected");
            inner.state["message"] = json!("终端已连接，收起和切页保留会话。");
            if let Some(pending) = inner.pending.take() {
                pending.send_replace(Some(Ok(inner.state.clone())));
            }
            inner.state.clone()
        };
        self.emit(state);
        Ok(())
    }
    fn finished(&self, id: u64, result: Result<()>, canceled: bool) {
        let state = {
            let mut inner = self.inner.lock().unwrap();
            if inner.id != id {
                return;
            }
            let error = result.err().map(|e| e.to_string());
            inner.cancel.cancel();
            inner.tx = None;
            inner.flow.clear();
            if let Some(pending) = inner.pending.take() {
                pending.send_replace(Some(Err(error
                    .clone()
                    .unwrap_or_else(|| "终端在就绪前关闭。".into()))));
            }
            inner.id = self.ids.fetch_add(1,Ordering::SeqCst)+1;
            inner.state["id"] = json!(inner.id);
            inner.state["generation"] = json!(self.devices.generation());
            inner.state["phase"] = json!(if error.is_some() && !canceled {
                "error"
            } else {
                "disconnected"
            });
            inner.state["message"] = json!(if canceled {
                "设备或终端已断开，远端会话保留。".into()
            } else {
                error.unwrap_or_else(|| "终端已退出，可重新连接。".into())
            });
            inner.state.clone()
        };
        self.emit(state);
    }
    async fn run(
        &self,
        connection: Arc<SshConnection>,
        generation: u64,
        id: u64,
        cols: u32,
        rows: u32,
        cancel: CancellationToken,
        flow: Arc<Flow>,
        mut input: mpsc::Receiver<Input>,
        sink: OutputSink,
    ) -> Result<()> {
        connection.prepare(crate::remote_env::Feature::Terminal, &cancel).await?;
        let name = self.name(&connection.profile);
        let command=python(include_str!("../resources/log-bootstrap.py"),json!(["logs",json!({"session":name,"source":include_str!("../resources/log-shell.bash").replace("\r\n","\n")}).to_string()]))?;
        let (output, _) = tokio::select! {_=cancel.cancelled()=>bail!("终端连接已取消。"),result=connection.exec(&command,250000,Duration::from_secs(12))=>result?};
        let info: Value = serde_json::from_str(output.trim())?;
        anyhow::ensure!(info["session"] == name, "远端终端身份不匹配。");
        if let Some(logs) = &self.logs {
            let _ = logs.attach(connection.clone(), generation, info.clone(),self.key.clone()).await;
        }
        if cancel.is_cancelled() { bail!("终端连接已取消。"); }
        {let mut inner=self.inner.lock().unwrap();anyhow::ensure!(inner.id==id,"终端连接已变化。");inner.state["host"]=info["host"].clone();inner.state["window"]=info["window"].clone();}
        let mut channel = connection.channel().await?;
        channel
            .request_pty(true, "xterm-256color", cols, rows, 0, 0, &[])
            .await?;
        channel
            .exec(
                true,
                // PortCanvas' VT parser reads UTF-8 regardless of the SSH login locale.
                // Replay any prior tmux pane history into primary scrollback before attaching.
                connection.remote_command(&attach_command(&name, rows)),
            )
            .await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut success = 0;
        let mut initial_data = false;
        let mut live = false;
        let operation=async{loop{tokio::select!{
            _=cancel.cancelled()=>break,
            _=tokio::time::sleep_until(deadline),if !live=>bail!("终端连接超时。"),
            request=input.recv(),if live=>{match request{Some(Input::Text(text))=>channel.data(text.as_bytes()).await?,Some(Input::Resize(cols,rows))=>channel.window_change(cols,rows,0,0).await?,None=>break,}},
            message=channel.wait()=>match message{
                Some(russh::ChannelMsg::Success)=>{success+=1;},
                Some(russh::ChannelMsg::Failure)=>bail!("远端拒绝PTY或终端启动请求。"),
                Some(russh::ChannelMsg::Data{data})=>{initial_data|=!data.is_empty();self.fanout(&data);flow.output(id,&data,&sink,&cancel).await?;},
                Some(russh::ChannelMsg::ExtendedData{data,..})=>{self.fanout(&data);flow.output(id,&data,&sink,&cancel).await?;},
                Some(russh::ChannelMsg::ExitStatus{exit_status})if exit_status!=0=>bail!("终端进程已退出，状态码 {exit_status}。"),None=>break,_=>{}}
            }
            if success>=2&&initial_data&&!live{self.connected(id,generation)?;live=true;}
        }Ok(())}.await;
        let _ = channel.eof().await;
        let _ = channel.close().await;
        operation
    }
    pub async fn reset(&self,remove:bool)->Result<Value>{
        let _operation=self.operation.lock().await;
        let (generation,connection)=self.devices.connection_with_generation()?;
        connection.prepare(crate::remote_env::Feature::Terminal, &connection.cancel).await?;
        anyhow::ensure!(connection.profile.terminal_name()==self.device_key,"设备连接已变化。");
        self.stop();
        if let Some(logs)=&self.logs{logs.close_terminal(&self.key,if remove{"用户关闭此终端。"}else{"用户手动重启此终端。"}).await?;}
        anyhow::ensure!(generation==self.devices.generation()&&!connection.cancel.is_cancelled(),"设备连接已变化。");
        let config=json!({"session":self.name(&connection.profile),"action":if remove{"remove"}else{"reset"},"source":include_str!("../resources/log-shell.bash").replace("\r\n","\n")});
        let command=python(include_str!("../resources/log-bootstrap.py"),json!(["logs",config.to_string()]))?;
        let (output,_)=connection.exec(&command,250000,Duration::from_secs(12)).await?;
        let info:Value=serde_json::from_str(output.trim())?;anyhow::ensure!(info["session"]==self.name(&connection.profile),"终端身份不匹配。");
        Ok(self.snapshot())
    }
    fn sender(&self, id: u64) -> Result<mpsc::Sender<Input>> {
        let inner = self.inner.lock().unwrap();
        if inner.id != id || inner.state["phase"] != "connected" || inner.cancel.is_cancelled() {
            bail!("终端连接已失效，请重新连接。");
        }
        inner.tx.clone().context("终端连接已关闭。")
    }
    pub async fn write(&self, id: u64, text: String) -> Result<()> {
        if text.len() > 65536 {
            bail!("单次输入过长，请分段粘贴。");
        }
        tokio::time::timeout(
            Duration::from_secs(2),
            self.sender(id)?.send(Input::Text(text)),
        )
        .await
        .context("终端输入队列繁忙。")??;
        Ok(())
    }
    pub async fn complete(&self,id:u64,prefix:String,commands:bool,directories:bool)->Result<Value>{
        let _=self.sender(id)?;
        anyhow::ensure!(prefix.len()<=2048&&!prefix.chars().any(|c|c<' '),"补全前缀无效或过长。");
        let(generation,connection)=self.devices.connection_with_generation()?;
        anyhow::ensure!(connection.profile.terminal_name()==self.device_key,"设备连接已变化。");
        let config=json!({"session":self.name(&connection.profile),"prefix":prefix,"commands":commands,"directories":directories});
        let command=python(include_str!("../resources/completion.py"),json!(["completion",config.to_string()]))?;
        let(output,_)=connection.exec(&command,250000,Duration::from_secs(8)).await?;
        let _=self.sender(id)?;anyhow::ensure!(generation==self.devices.generation(),"终端连接已变化。");
        Ok(serde_json::from_str(output.trim()).context("无法读取补全结果。")?)
    }
    pub async fn resize(&self, id: u64, cols: u32, rows: u32) -> Result<()> {
        dimensions(cols, rows)?;
        tokio::time::timeout(
            Duration::from_secs(2),
            self.sender(id)?.send(Input::Resize(cols, rows)),
        )
        .await
        .context("终端尺寸队列繁忙。")??;
        Ok(())
    }
    pub fn ack(&self, id: u64, sequence: u64) {
        let inner = self.inner.lock().unwrap();
        if inner.id == id {
            inner.flow.ack(sequence);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn namespace_preserves_default_and_isolates_tests() {
        let data: crate::profiles::ProfileData =
            serde_json::from_str(include_str!("../tests/fixtures/devices.json")).unwrap();
        let p = data.devices[0].clone();
        assert_eq!(session_name(&p, None), "wcs-a96d1d05b24621e4-logs");
        assert_ne!(session_name(&p, None), session_name(&p, Some("test")));
        assert_eq!(session_name_for(&p,None,"main"),session_name(&p,None));
        let one=session_name_for(&p,None,"550e8400-e29b-41d4-a716-446655440000");
        let two=session_name_for(&p,None,"550e8400-e29b-41d4-a716-446655440001");
        assert_ne!(one,two);assert_ne!(one,session_name(&p,None));
        assert_ne!(one,session_name_for(&p,Some("test"),"550e8400-e29b-41d4-a716-446655440000"));
    }
    #[test]
    fn terminal_stream_ids_are_unique_across_tabs_and_stops(){
        let devices=DeviceManager::new(Arc::new(|_,_|{}));let ids=Arc::new(AtomicU64::new(0));
        let one=TerminalService::new(devices.clone(),None,None,"main".into(),"device".into(),ids.clone());
        let two=TerminalService::new(devices,None,None,"second".into(),"device".into(),ids);
        one.stop();let first=one.snapshot()["id"].as_u64().unwrap();two.stop();let second=two.snapshot()["id"].as_u64().unwrap();one.stop();
        assert!(first<second&&second<one.snapshot()["id"].as_u64().unwrap());
    }
    #[tokio::test]
    async fn binary_frames_and_ack_release_only_owned_credits() {
        let flow = Flow::new();
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let target = bytes.clone();
        let sink: OutputSink = Arc::new(move |data| {
            target.lock().unwrap().push(data);
            Ok(())
        });
        flow.output(7, b"abc", &sink, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(flow.credits.available_permits(), 256 * 1024 - 3);
        assert_eq!(&bytes.lock().unwrap()[0][16..], b"abc");
        flow.ack(999);
        assert_eq!(flow.credits.available_permits(), 256 * 1024 - 3);
        flow.ack(1);
        assert_eq!(flow.credits.available_permits(), 256 * 1024);
        assert!(dimensions(1, 30).is_err());
    }
    #[test]
    fn attach_command_replays_history_and_execs_tmux() {
        let cmd = attach_command("wcs-a96d1d05b24621e4-logs", 24);
        assert!(cmd.contains("capture-pane -ep -S -2000 -E -1 -t =wcs-a96d1d05b24621e4-logs:0"));
        assert!(cmd.contains("-lt 23"));
        assert!(cmd.ends_with("exec tmux -u -L wcs-terminal -f /dev/null attach-session -t =wcs-a96d1d05b24621e4-logs"));
        let single_row = attach_command("wcs-a96d1d05b24621e4-logs", 1);
        assert!(single_row.contains("-lt 0"));
        // Never pass `-d` to attach-session: logs.rs shares the session with a `-C` control client.
        assert!(!cmd.contains("attach-session -d"));
        let bootstrap = include_str!("../resources/log-bootstrap.py");
        assert!(bootstrap.contains("'window-size','latest'"));
    }
    #[test]
    fn client_namespace_isolates_machines_and_copied_portable_folders() {
        let data: crate::profiles::ProfileData =
            serde_json::from_str(include_str!("../tests/fixtures/devices.json")).unwrap();
        let p = data.devices[0].clone();
        let sandbox = tempfile::tempdir_in(
            std::env::var_os("WCS_TEST_ROOT").expect("isolated WCS_TEST_ROOT"),
        )
        .unwrap();
        let pc_a = sandbox.path().join("pc-a");
        let pc_b = sandbox.path().join("pc-b");

        let ns_a1 = client_namespace_with_host(&pc_a, "host-alpha").unwrap();
        let ns_a2 = client_namespace_with_host(&pc_a, "host-alpha").unwrap();
        assert_eq!(ns_a1, ns_a2, "same machine + data dir must keep persistent sessions");

        let ns_b = client_namespace_with_host(&pc_b, "host-beta").unwrap();
        assert_ne!(ns_a1, ns_b);

        // Even if pc_a's portable folder (including terminal-client.id) is copied to pc_b's machine:
        let ns_copied_to_b = client_namespace_with_host(&pc_a, "host-beta").unwrap();
        assert_ne!(ns_a1, ns_copied_to_b);

        // Resulting session names must satisfy log-bootstrap.py / completion.py strict regex.
        let valid = regex::Regex::new(r"^wcs-[a-f0-9]{16}-logs$").unwrap();
        let sess_a = session_name_for(&p, Some(&ns_a1), "main");
        let sess_b = session_name_for(&p, Some(&ns_b), "main");
        let sess_copied = session_name_for(&p, Some(&ns_copied_to_b), "main");
        let sess_ai_a = session_name_for(&p, Some(&ns_a1), "ai");
        let sess_ai_b = session_name_for(&p, Some(&ns_b), "ai");
        for name in [&sess_a, &sess_b, &sess_copied, &sess_ai_a, &sess_ai_b] {
            assert!(valid.is_match(name), "invalid tmux session name: {name}");
        }
        assert_ne!(sess_a, sess_b);
        assert_ne!(sess_a, sess_copied);
        assert_ne!(sess_ai_a, sess_ai_b);
    }
}
