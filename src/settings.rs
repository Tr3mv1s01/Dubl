use crate::{PathBuf, data};
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Settings {
    pub roots: Vec<PathBuf>,
    pub excluded: Vec<PathBuf>,
    pub extensions: Vec<String>,
    pub min: u64,
    pub max: u64,
    pub mode: usize,
    pub priority: PathBuf,
    pub dark: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            roots: vec![],
            excluded: vec![],
            extensions: vec![],
            min: 0,
            max: u64::MAX,
            mode: 1,
            priority: PathBuf::new(),
            dark: true,
        }
    }
}
impl Settings {
    pub fn load() -> Self {
        let mut value: Self = std::fs::read(data().join("settings.json"))
            .ok()
            .and_then(|b| {
                serde_json::from_slice(&b)
                    .map_err(|e| crate::logging::log(&e.to_string()))
                    .ok()
            })
            .unwrap_or_default();
        value.mode = value.mode.min(2);
        value
    }
    pub fn save(&self) -> anyhow::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(data())?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(data().join("settings.json"))?;
        Ok(())
    }
}
