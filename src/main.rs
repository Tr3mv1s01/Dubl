#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod cache;
mod duplicates;
mod file_operations;
mod hashing;
mod logging;
mod scanner;
mod security;
mod settings;
#[cfg(test)]
mod tests;
mod ui;
use serde::Serialize;
pub use settings::Settings;
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, atomic::AtomicBool},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub path: PathBuf,
    pub size: u64,
    pub created: u64,
    pub modified: u64,
    pub id: String,
    pub protected: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct Group {
    pub files: Vec<Entry>,
}
#[derive(Clone, Debug)]
pub enum Action {
    Trash,
    Move(PathBuf),
    Delete,
}
#[derive(Default)]
pub struct Control {
    pub pause: AtomicBool,
    pub stop: AtomicBool,
    pub progress: Mutex<Progress>,
}
#[derive(Default, Clone, Debug)]
pub struct Progress {
    pub stage: String,
    pub found: u64,
    pub checked: u64,
    pub groups: u64,
    pub saved: u64,
    pub bytes: u64,
    pub fraction: f32,
    pub errors: u64,
}

pub fn data() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::current_exe()
            .unwrap_or_default()
            .with_file_name("DublData");
        let base = if dir.join("portable.flag").is_file() {
            dir
        } else {
            PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Dubl")
        };
        let _ = std::fs::create_dir_all(&base);
        base
    })
    .clone()
}

pub fn export(groups: &[Group], path: &Path) -> anyhow::Result<()> {
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    match path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
        .as_str()
    {
        "json" => {
            let mut out = std::io::BufWriter::new(&mut tmp);
            serde_json::to_writer_pretty(&mut out, groups)?;
            out.flush()?;
        }
        "csv" => {
            tmp.write_all(&[239, 187, 191])?;
            let mut out = csv::WriterBuilder::new()
                .delimiter(b';')
                .from_writer(&mut tmp);
            out.write_record([
                "Группа",
                "Путь",
                "Байт",
                "Создан (FILETIME)",
                "Изменён (FILETIME)",
                "Защита",
            ])?;
            for (n, g) in groups.iter().enumerate() {
                for f in &g.files {
                    out.serialize((n + 1, &f.path, f.size, f.created, f.modified, f.protected))?;
                }
            }
            out.flush()?;
        }
        _ => anyhow::bail!("Укажите расширение .csv или .json"),
    }
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path).map_err(|e| e.error)?;
    logging::log(&format!("Экспорт: {}", path.display()));
    Ok(())
}

fn fonts(ctx: &eframe::egui::Context) {
    use eframe::egui::*;
    let mut defs = FontDefinitions::default();
    for (key, file, family) in [
        ("regular", "segoeui.ttf", FontFamily::Proportional),
        ("bold", "segoeuib.ttf", FontFamily::Name("bold".into())),
    ] {
        let mut list = defs.families[&FontFamily::Proportional].clone();
        if let Ok(bytes) = std::fs::read(
            PathBuf::from(std::env::var_os("WINDIR").unwrap_or_default())
                .join("Fonts")
                .join(file),
        ) {
            defs.font_data
                .insert(key.into(), FontData::from_owned(bytes).into());
            list.insert(0, key.into());
        }
        defs.families.insert(family, list);
    }
    ctx.set_fonts(defs);
}

fn main() {
    let opts = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1370., 820.])
            .with_min_inner_size([970., 640.]),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "Дубль",
        opts,
        Box::new(|cc| {
            fonts(&cc.egui_ctx);
            Ok(Box::new(ui::App::new(cc)))
        }),
    ) {
        rfd::MessageDialog::new()
            .set_title("Ошибка запуска")
            .set_description(e.to_string())
            .show();
    }
}
