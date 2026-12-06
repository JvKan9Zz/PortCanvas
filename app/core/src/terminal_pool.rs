use crate::{logs::LogService, session::DeviceManager, terminal::TerminalService};
#[cfg(test)]use crate::profiles::atomic_json;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, path::PathBuf, sync::{atomic::AtomicU64, Arc, Mutex}, time::SystemTime};

pub const AI_TAB_KEY: &str = "ai";
pub const MAX_TAB_NAME_CHARS: usize = 40;

pub fn normalize_tab_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_TAB_NAME_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn valid_tab_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= MAX_TAB_NAME_CHARS
        && !name.chars().any(char::is_control)
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Tab {
    pub key: String,
    pub number: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}
impl Tab {
    fn main() -> Self {
        Self { key: "main".into(), number: 1, name: None }
    }
    fn ai() -> Self {
        Self { key: AI_TAB_KEY.into(), number: 0, name: None }
    }
    pub fn default_title(&self) -> String {
        if self.key == AI_TAB_KEY {
            "AI 终端".into()
        } else {
            format!("终端 {}", self.number)
        }
    }
    pub fn title(&self) -> String {
        self.name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.default_title())
    }
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Catalog { devices: BTreeMap<String, Vec<Tab>> }
fn valid_device_key(device: &str) -> bool {
    device.len() == 20
        && device.starts_with("wcs-")
        && device.as_bytes()[4..].iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
pub fn validate_key(key:&str)->Result<()> {
    if key!="main" && key!=AI_TAB_KEY && !(key.len()==36 && uuid::Uuid::parse_str(key).is_ok()) {bail!("终端标识无效。");} Ok(())
}
impl Catalog {
    fn save(&self,file:&PathBuf)->Result<()>{crate::config_json::write(file,self)}
    fn read(file:&PathBuf)->Result<Self> {
        if !file.exists(){return Ok(Self::default());}
        anyhow::ensure!(fs::metadata(file)?.len()<=1024*1024,"终端列表超过1MiB，原文件保留。");
        Self::decode(&fs::read(file)?)
    }
    fn decode(bytes:&[u8])->Result<Self>{
        let data:Self=serde_json::from_slice(bytes).context("终端列表读取失败，原文件保留。")?;
        for (device,tabs) in &data.devices {
            anyhow::ensure!(valid_device_key(device),"设备终端标识无效。");
            let mut keys=std::collections::BTreeSet::new();let mut numbers=std::collections::BTreeSet::new();
            for tab in tabs {
                validate_key(&tab.key)?;
                let valid_number = if tab.key == AI_TAB_KEY {
                    true
                } else {
                    tab.number > 0 && (tab.key != "main" || tab.number == 1) && numbers.insert(tab.number)
                };
                anyhow::ensure!(valid_number && keys.insert(&tab.key), "终端列表存在重复或无效标识。");
                if let Some(name) = &tab.name {
                    anyhow::ensure!(valid_tab_name(name), "终端名称无效。");
                }
            }
        } Ok(data)
    }
    fn tabs(&self,device:&str)->Vec<Tab> {self.devices.get(device).cloned().unwrap_or_else(||vec![Tab::main()])}
    fn normalize_ai(tabs: &mut [Tab]) -> bool {
        let mut changed = false;
        for tab in tabs.iter_mut() {
            if tab.key == AI_TAB_KEY && tab.number != 0 {
                tab.number = 0;
                changed = true;
            }
        }
        changed
    }
    fn add(&mut self,device:&str)->Result<Tab> {
        let tabs=self.devices.entry(device.into()).or_insert_with(||vec![Tab::main()]);
        Self::normalize_ai(tabs);
        let used: std::collections::BTreeSet<u32> = tabs
            .iter()
            .filter(|tab| tab.key != AI_TAB_KEY)
            .map(|tab| tab.number)
            .collect();
        let number = (1..=u32::MAX)
            .find(|candidate| !used.contains(candidate))
            .context("终端编号已用尽。")?;
        let key = if number == 1 && !tabs.iter().any(|tab| tab.key == "main") {
            "main".into()
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        let tab = Tab { key, number, name: None };
        tabs.push(tab.clone());
        Ok(tab)
    }
    fn ensure_ai(&mut self,device:&str)->Result<(Tab,bool)> {
        let tabs=self.devices.entry(device.into()).or_insert_with(||vec![Tab::main()]);
        let normalized = Self::normalize_ai(tabs);
        if let Some(existing)=tabs.iter().find(|tab|tab.key==AI_TAB_KEY).cloned() {
            return Ok((existing, normalized));
        }
        let tab = Tab::ai();
        tabs.insert(0, tab.clone());
        Ok((tab,true))
    }
    fn rename(&mut self, device: &str, key: &str, raw_name: &str) -> Result<Tab> {
        let tabs = self.devices.entry(device.into()).or_insert_with(|| vec![Tab::main()]);
        Self::normalize_ai(tabs);
        let tab = tabs
            .iter_mut()
            .find(|tab| tab.key == key)
            .context("终端已关闭，请重新选择。")?;
        tab.name = normalize_tab_name(raw_name);
        Ok(tab.clone())
    }
}
pub(crate) fn validate_catalog(bytes:&[u8])->Result<()>{Catalog::decode(bytes).map(|_|())}
#[derive(Clone)]
pub struct TerminalPool {
    devices: DeviceManager,
    logs: LogService,
    namespace: Option<String>,
    file: PathBuf,
    catalog_cache: Arc<Mutex<Option<(Option<(Option<SystemTime>, u64)>, Catalog)>>>,
    entries: Arc<Mutex<BTreeMap<String,TerminalService>>>,
    ids: Arc<AtomicU64>,
}
impl TerminalPool {
    pub fn new(devices:DeviceManager,logs:LogService,namespace:Option<String>,file:PathBuf)->Self {
        Self{devices,logs,namespace,file,catalog_cache:Arc::new(Mutex::new(None)),entries:Arc::new(Mutex::new(BTreeMap::new())),ids:Arc::new(AtomicU64::new(0))}
    }
    fn file_stamp(&self) -> Option<(Option<SystemTime>, u64)> {
        fs::metadata(&self.file).ok().map(|meta| (meta.modified().ok(), meta.len()))
    }
    fn read_catalog_locked(&self, cache: &mut Option<(Option<(Option<SystemTime>, u64)>, Catalog)>) -> Result<Catalog> {
        let stamp = self.file_stamp();
        if let Some((cached_stamp, catalog)) = cache.as_ref() {
            if *cached_stamp == stamp {
                return Ok(catalog.clone());
            }
        }
        let catalog = Catalog::read(&self.file)?;
        *cache = Some((stamp, catalog.clone()));
        Ok(catalog)
    }
    fn save_catalog_locked(&self, cache: &mut Option<(Option<(Option<SystemTime>, u64)>, Catalog)>, catalog: &Catalog) -> Result<()> {
        catalog.save(&self.file)?;
        *cache = Some((self.file_stamp(), catalog.clone()));
        Ok(())
    }
    fn device(&self,expected:Option<&str>)->Result<String>{
        let device=self.devices.connection()?.profile.terminal_name();
        if let Some(expected)=expected.filter(|s|!s.is_empty()){anyhow::ensure!(expected==device,"设备连接已变化，请重新选择终端。");}Ok(device)
    }
    pub fn get(&self,key:&str,expected:Option<&str>)->Result<TerminalService>{
        validate_key(key)?;let device=self.device(expected)?;
        let mut cache=self.catalog_cache.lock().unwrap();let catalog=self.read_catalog_locked(&mut cache)?;
        anyhow::ensure!(catalog.tabs(&device).iter().any(|tab|tab.key==key),"终端已关闭，请重新选择。");
        let mut entries=self.entries.lock().unwrap();
        Ok(entries.entry(format!("{device}:{key}")).or_insert_with(||TerminalService::new(self.devices.clone(),self.namespace.clone(),Some(self.logs.clone()),key.into(),device,self.ids.clone())).clone())
    }
    pub fn session_name_for_key(&self, profile: &crate::profiles::Profile, key: &str) -> String {
        crate::terminal::session_name_for(profile, self.namespace.as_deref(), key)
    }
    pub fn own_sessions(&self, profile: &crate::profiles::Profile) -> Vec<String> {
        let device = profile.terminal_name();
        let mut keys = std::collections::BTreeSet::new();
        keys.insert("main".to_owned());
        keys.insert(AI_TAB_KEY.to_owned());
        if let Ok(mut cache) = self.catalog_cache.lock() {
            if let Ok(catalog) = self.read_catalog_locked(&mut cache) {
                for tab in catalog.tabs(&device) {
                    keys.insert(tab.key);
                }
            }
        }
        if let Ok(entries) = self.entries.lock() {
            let prefix = format!("{device}:");
            for full in entries.keys() {
                if let Some(key) = full.strip_prefix(&prefix) {
                    keys.insert(key.to_owned());
                }
            }
        }
        keys.into_iter()
            .map(|key| crate::terminal::session_name_for(profile, self.namespace.as_deref(), &key))
            .collect()
    }
    pub fn list(&self)->Result<Value>{
        let Ok(device)=self.device(None) else {return Ok(json!({"deviceKey":"","tabs":[{"key":"main","number":1,"name":"","title":"终端 1","closable":true,"state":{"key":"main","id":0,"phase":"disconnected","message":"连接设备后可打开终端。"}}]}));};
        let tabs={let mut cache=self.catalog_cache.lock().unwrap();self.read_catalog_locked(&mut cache)?.tabs(&device)};
        let entries=self.entries.lock().unwrap();
        Ok(json!({"deviceKey":device,"tabs":tabs.iter().map(|tab|json!({"key":tab.key,"number":tab.number,"name":tab.name.as_deref().unwrap_or(""),"title":tab.title(),"closable":tab.key != AI_TAB_KEY,"state":entries.get(&format!("{device}:{}",tab.key)).map(TerminalService::snapshot).unwrap_or_else(||json!({"key":tab.key,"deviceKey":device,"id":0,"phase":"disconnected","message":"点击连接或恢复此终端。"}))})).collect::<Vec<_>>()}))
    }
    pub fn snapshot(&self,key:&str)->Result<Value>{
        validate_key(key)?;
        if self.devices.connection().is_err(){return Ok(json!({"key":key,"id":0,"phase":"disconnected","message":"设备尚未连接。"}));}
        Ok(self.get(key,None)?.snapshot())
    }
    pub fn title(&self,key:&str)->Result<String>{
        let device=self.device(None)?;let mut cache=self.catalog_cache.lock().unwrap();
        self.read_catalog_locked(&mut cache)?.tabs(&device).iter().find(|tab|tab.key==key).map(Tab::title).context("终端已关闭。")
    }
    pub fn create(&self,expected:Option<&str>)->Result<Value>{
        let device=self.device(expected)?;
        let tab={let mut cache=self.catalog_cache.lock().unwrap();let mut catalog=self.read_catalog_locked(&mut cache)?;let tab=catalog.add(&device)?;self.save_catalog_locked(&mut cache,&catalog)?;tab};
        Ok(json!({"key":tab.key,"catalog":self.list()?}))
    }
    pub fn rename(&self, key: &str, name: &str, expected: Option<&str>) -> Result<Value> {
        validate_key(key)?;
        let device = self.device(expected)?;
        {
            let mut cache = self.catalog_cache.lock().unwrap();
            let mut catalog = self.read_catalog_locked(&mut cache)?;
            catalog.rename(&device, key, name)?;
            self.save_catalog_locked(&mut cache, &catalog)?;
        }
        self.list()
    }
    pub fn ensure_ai(&self,expected:Option<&str>)->Result<TerminalService>{
        let device=self.device(expected)?;
        {
            let mut cache=self.catalog_cache.lock().unwrap();
            let mut catalog=self.read_catalog_locked(&mut cache)?;
            let (_,created)=catalog.ensure_ai(&device)?;
            if created {
                self.save_catalog_locked(&mut cache,&catalog)?;
            }
        }
        self.get(AI_TAB_KEY,Some(&device))
    }
    pub fn stop_all(&self){
        let entries={let mut entries=self.entries.lock().unwrap();std::mem::take(&mut *entries)};
        for service in entries.values(){service.stop();}
    }
    pub fn stop(&self,key:&str)->Result<()> {
        validate_key(key)?;if self.devices.connection().is_ok(){self.get(key,None)?.stop();}Ok(())
    }
    pub fn ack(&self,key:&str,id:u64,sequence:u64){
        for service in self.entries.lock().unwrap().values(){if service.key()==key{service.ack(id,sequence);}}
    }
    pub async fn remove(&self,key:&str,expected:Option<&str>)->Result<Value>{
        validate_key(key)?;
        anyhow::ensure!(key != AI_TAB_KEY, "AI 终端不可关闭。");
        let device=self.device(expected)?;let service=self.get(key,Some(&device))?;
        service.reset(true).await?;
        {let mut cache=self.catalog_cache.lock().unwrap();let mut catalog=self.read_catalog_locked(&mut cache)?;
        let mut tabs=catalog.tabs(&device);tabs.retain(|tab|tab.key!=key);catalog.devices.insert(device.clone(),tabs);self.save_catalog_locked(&mut cache,&catalog)?;}
        self.entries.lock().unwrap().remove(&format!("{device}:{key}"));self.logs.forget_terminal(key);self.list()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_persists_independent_tabs_and_rejects_invalid_targets(){
        let root=PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap()).join(uuid::Uuid::new_v4().to_string());let file=root.join("terminals.json");
        let mut catalog=Catalog::read(&file).unwrap();let device="wcs-fedcba9876543210";
        let a=catalog.add(device).unwrap();let b=catalog.add(device).unwrap();assert_ne!(a.key,b.key);assert_eq!((a.number,b.number),(2,3));
        atomic_json(&file,&catalog).unwrap();let restored=Catalog::read(&file).unwrap();assert_eq!(restored.tabs(device)[1].key,a.key);
        assert_eq!(restored.tabs("wcs-1111111111111111").len(),1);assert!(validate_key("main;kill-server").is_err());
        catalog.devices.get_mut(device).unwrap().push(a);atomic_json(&file,&catalog).unwrap();assert!(Catalog::read(&file).is_err());
    }
    #[test]
    fn unknown_catalog_fields_stay_with_their_tabs_and_closed_tabs_do_not_return(){
        let root=PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap()).join(uuid::Uuid::new_v4().to_string());fs::create_dir_all(&root).unwrap();let file=root.join("terminals.json");let device="wcs-1234567890abcdef";let key=uuid::Uuid::new_v4().to_string();
        atomic_json(&file,&json!({"futureCatalog":{"value":true},"devices":{device:[{"key":"main","number":1,"futureTab":"A"},{"key":key,"number":2,"futureTab":"B"}]}})).unwrap();
        let mut catalog=Catalog::read(&file).unwrap();catalog.devices.get_mut(device).unwrap().reverse();catalog.add(device).unwrap();catalog.save(&file).unwrap();let raw:Value=serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();assert_eq!(raw["devices"][device][0]["futureTab"],"B");assert_eq!(raw["devices"][device][1]["futureTab"],"A");assert_eq!(raw["futureCatalog"]["value"],true);
        catalog.devices.get_mut(device).unwrap().retain(|tab|tab.key=="main");catalog.save(&file).unwrap();let raw:Value=serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();assert_eq!(raw["devices"][device].as_array().unwrap().len(),1);assert_eq!(raw["devices"][device][0]["futureTab"],"A");
        catalog.devices.insert(device.into(),vec![]);catalog.save(&file).unwrap();assert!(Catalog::read(&file).unwrap().tabs(device).is_empty());fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn an_explicitly_empty_catalog_stays_closed_until_user_creates(){
        let root=PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap()).join(uuid::Uuid::new_v4().to_string());let file=root.join("terminals.json");let device="wcs-fedcba9876543210";
        let mut catalog=Catalog::default();catalog.devices.insert(device.into(),vec![]);atomic_json(&file,&catalog).unwrap();
        let mut restored=Catalog::read(&file).unwrap();assert!(restored.tabs(device).is_empty());assert_eq!(restored.add(device).unwrap().key,"main");assert_eq!(restored.tabs(device).len(),1);
    }
    #[test]
    fn new_terminal_fills_lowest_missing_number_and_ai_does_not_consume_numbers() {
        let root = PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap()).join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&root).unwrap();
        let file = root.join("terminals.json");
        let device = "wcs-abcdef0123456789";

        // Legacy file where only AI terminal remained with number 2 (main closed previously).
        atomic_json(&file, &json!({"devices": {device: [{"key": "ai", "number": 2}]}})).unwrap();
        let mut catalog = Catalog::read(&file).unwrap();
        let first = catalog.add(device).unwrap();
        assert_eq!((first.key.as_str(), first.number, first.title().as_str()), ("main", 1, "终端 1"));
        let second = catalog.add(device).unwrap();
        assert_eq!((second.number, second.title().as_str()), (2, "终端 2"));
        let third = catalog.add(device).unwrap();
        assert_eq!((third.number, third.title().as_str()), (3, "终端 3"));
        // AI tab normalized to 0 so it never steals 1/2/3.
        let ai = catalog.tabs(device).into_iter().find(|t| t.key == AI_TAB_KEY).unwrap();
        assert_eq!(ai.number, 0);

        // Removing terminal 2 and creating again reuses 2 rather than jumping to 4.
        catalog.devices.get_mut(device).unwrap().retain(|t| t.key != second.key);
        let reused = catalog.add(device).unwrap();
        assert_eq!((reused.number, reused.title().as_str()), (2, "终端 2"));

        // Fresh device with AI ensured still allocates 2 after main (1), not 3.
        let fresh = "wcs-0011223344556677";
        let (ai_fresh, created) = catalog.ensure_ai(fresh).unwrap();
        assert!(created);
        assert_eq!(ai_fresh.number, 0);
        let next = catalog.add(fresh).unwrap();
        assert_eq!(next.number, 2);
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn rename_persists_custom_name_clears_to_default_and_preserves_unknown_fields() {
        let root = PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap()).join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&root).unwrap();
        let file = root.join("terminals.json");
        let device = "wcs-1234567890abcdef";
        atomic_json(
            &file,
            &json!({"devices": {device: [{"key": "ai", "number": 0, "futureAi": 1}, {"key": "main", "number": 1, "futureTab": "keep"}]}}),
        )
        .unwrap();
        let mut catalog = Catalog::read(&file).unwrap();
        let renamed = catalog.rename(device, "main", "  视觉调试\n\t 节点  ").unwrap();
        assert_eq!(renamed.name.as_deref(), Some("视觉调试 节点"));
        assert_eq!(renamed.title(), "视觉调试 节点");
        catalog.save(&file).unwrap();

        let reloaded = Catalog::read(&file).unwrap();
        assert_eq!(reloaded.tabs(device)[1].title(), "视觉调试 节点");
        let raw: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["devices"][device][1]["futureTab"], "keep");

        // Clearing custom name restores default title and removes "name" key cleanly.
        let cleared = catalog.rename(device, "main", " \t\n ").unwrap();
        assert!(cleared.name.is_none());
        assert_eq!(cleared.title(), "终端 1");
        catalog.save(&file).unwrap();
        let raw_after: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert!(raw_after["devices"][device][1].get("name").is_none());
        assert_eq!(raw_after["devices"][device][1]["futureTab"], "keep");

        // AI terminal remark also works and clears back to "AI 终端".
        let ai_renamed = catalog.rename(device, AI_TAB_KEY, "AI 编译").unwrap();
        assert_eq!(ai_renamed.title(), "AI 编译");
        let ai_cleared = catalog.rename(device, AI_TAB_KEY, "").unwrap();
        assert_eq!(ai_cleared.title(), "AI 终端");
        let _ = fs::remove_dir_all(root);
    }
    #[tokio::test]
    async fn ai_terminal_cannot_be_removed() {
        let root = PathBuf::from(std::env::var_os("WCS_TEST_ROOT").unwrap()).join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&root).unwrap();
        let devices = DeviceManager::new(Arc::new(|_, _| {}));
        let logs = LogService::new(
            devices.clone(),
            root.join("log-settings.json"),
            root.join("logs"),
        )
        .unwrap();
        let pool = TerminalPool::new(devices, logs, None, root.join("terminals.json"));
        let err = pool.remove(AI_TAB_KEY, None).await.unwrap_err();
        assert!(err.to_string().contains("AI 终端不可关闭"));
        let _ = fs::remove_dir_all(root);
    }
}
