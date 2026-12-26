use super::*;
use std::{
    fs,
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

#[test]
fn export_unicode_no_overwrite() -> anyhow::Result<()> {
    let d = tempfile::tempdir()?;
    let file = d.path().join("Мой;файл №2.txt");
    fs::write(&file, b"123")?;
    let g = [Group {
        files: vec![security::snapshot(&file)?],
    }];
    for ext in ["csv", "json"] {
        let p = d.path().join(format!("out.{ext}"));
        export(&g, &p)?;
        assert!(fs::read_to_string(&p)?.contains("Мой;файл"));
        assert!(export(&[], &p).is_err());
    }
    Ok(())
}

#[test]
fn pause_cancel_restart_missing_root() -> anyhow::Result<()> {
    let d = tempfile::tempdir()?;
    let dir = d.path().join("root");
    fs::create_dir(&dir)?;
    for f in ["1", "2"] {
        fs::write(dir.join(f), [])?;
    }
    let s = Settings {
        roots: vec![dir.clone()],
        ..Default::default()
    };
    let db = d.path().join("db");
    let c = Arc::new(Control::default());
    c.pause.store(true, Ordering::SeqCst);
    let work = (s.clone(), c.clone(), db.clone());
    let h = std::thread::spawn(move || duplicates::scan(work.0, work.1, work.2));
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert!(!h.is_finished());
    c.stop.store(true, Ordering::SeqCst);
    assert!(h.join().unwrap().is_err());
    assert_eq!(
        duplicates::scan(s.clone(), Arc::default(), db.clone())?.len(),
        1
    );
    fs::rename(dir, d.path().join("gone"))?;
    let c = Arc::new(Control::default());
    let result = duplicates::scan(s, c.clone(), db);
    assert!(result.is_err() || c.progress.lock().unwrap().errors > 0);
    Ok(())
}

#[test]
#[ignore = "Creates 50,000 temporary files"]
fn benchmark_50k() -> anyhow::Result<()> {
    let d = tempfile::tempdir_in(std::env::current_dir()?)?;
    let dir = d.path().join("dataset");
    fs::create_dir(&dir)?;
    for n in 0u32..50000 {
        let root = dir.join((n / 500).to_string());
        if n % 500 == 0 {
            fs::create_dir(&root)?;
        }
        let mut buf = [0u8; 4096];
        buf[..4].copy_from_slice(&(if n < 10000 { n / 2 } else { n }).to_le_bytes());
        fs::write(root.join(format!("{n}.txt")), buf)?;
    }
    for run in 1..=2 {
        let c = Arc::new(Control::default());
        let start = Instant::now();
        let g = duplicates::scan(
            Settings {
                roots: vec![dir.clone()],
                ..Default::default()
            },
            c.clone(),
            d.path().join("db"),
        )?;
        println!(
            "run {run} {:?} {:?}",
            start.elapsed(),
            c.progress.lock().unwrap()
        );
        assert_eq!(g.len(), 5000);
    }
    Ok(())
}

#[test]
fn hidden_file_is_found_and_protected() -> anyhow::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let d = tempfile::tempdir_in(std::env::current_dir()?)?;
    let dir = d.path().join("input");
    fs::create_dir(&dir)?;
    let p = dir.join("hidden.txt");
    drop(
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .attributes(windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN)
            .open(&p)?,
    );
    fs::write(dir.join("visible.txt"), [])?;
    let result = duplicates::scan(
        Settings {
            roots: vec![dir],
            ..Default::default()
        },
        Arc::default(),
        d.path().join("db"),
    )?;
    assert_eq!(result.len(), 1);
    assert!(result[0].files.iter().any(|e| e.path == p && e.protected));
    Ok(())
}
