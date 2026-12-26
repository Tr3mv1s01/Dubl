use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    sync::Mutex,
};
static LOCK: Mutex<()> = Mutex::new(());
pub fn log(msg: &str) {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = crate::data().join("operations.log");
    let result = OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .and_then(|mut f| {
            writeln!(
                f,
                "{}  {}",
                chrono::Local::now().format("%F %T"),
                msg.replace(['\n', '\r'], " ")
            )
        });
    if let Err(e) = result {
        eprintln!("Журнал: {e}");
        *ERROR.lock().unwrap() = e.to_string();
    }
}
static ERROR: Mutex<String> = Mutex::new(String::new());
pub fn tail() -> String {
    let mut bytes = vec![];
    if let Ok(mut f) = File::open(crate::data().join("operations.log")) {
        let offset = f
            .metadata()
            .map(|m| m.len().saturating_sub(65536))
            .unwrap_or(0);
        let _ = f.seek(SeekFrom::Start(offset));
        let _ = f.take(65536).read_to_end(&mut bytes);
    }
    let error = ERROR.lock().unwrap().clone();
    format!(
        "{}{}",
        if error.is_empty() {
            String::new()
        } else {
            format!("Ошибка записи журнала: {error}\n")
        },
        String::from_utf8_lossy(&bytes)
    )
}
