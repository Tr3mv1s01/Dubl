use crate::{
    Control, Entry, Group, Settings, cache,
    hashing::{self, Digest},
    logging, scanner,
};
use anyhow::{Result, bail};
use rayon::prelude::*;
use rusqlite::{Connection, Row, params};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

pub fn checkpoint(c: &Control) -> Result<()> {
    loop {
        if c.stop.load(Ordering::Relaxed) {
            bail!("Остановлено")
        }
        if !c.pause.load(Ordering::Relaxed) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}
pub fn issue(c: &Control, p: &Path, e: impl std::fmt::Display) {
    if !c.stop.load(Ordering::Relaxed) {
        c.progress.lock().unwrap().errors += 1;
        logging::log(&format!("Пропуск • {} • {e}", p.display()));
    }
}
fn stage(c: &Control, name: &str, fraction: f32) {
    let mut p = c.progress.lock().unwrap();
    p.stage = name.into();
    p.fraction = fraction;
}
fn entry(r: &Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: r.get(1)?,
        path: scanner::decode(r.get(2)?),
        size: r.get(3)?,
        created: r.get::<_, i64>(4)? as u64,
        modified: r.get::<_, i64>(5)? as u64,
        protected: r.get(6)?,
    })
}
fn count(db: &Connection, c: &Control) -> Result<u64> {
    let n = db.query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0))?;
    let mut p = c.progress.lock().unwrap();
    p.checked = p.found - n;
    Ok(n)
}
fn prune(db: &Connection, index: &str, fields: &str) -> Result<()> {
    db.execute_batch(&format!("CREATE INDEX {index} ON items({fields});
 DELETE FROM items WHERE rowid IN (SELECT MIN(rowid) FROM items GROUP BY {fields} HAVING COUNT(*)=1);
 DROP INDEX {index};"))?;
    Ok(())
}
struct Job {
    row: i64,
    e: Entry,
    partial: Digest,
    stamp: i64,
    hit: Option<Digest>,
}
fn pass(db: &Connection, c: &Control, pool: &rayon::ThreadPool, full: bool) -> Result<()> {
    let total = count(db, c)?;
    let mut last = 0i64;
    let mut done = 0;
    let mut read =
        db.prepare("SELECT rowid, * FROM items WHERE rowid>? ORDER BY rowid LIMIT 256")?;
    let mut update = db.prepare(if full {
        "UPDATE items SET digest=?1,changed=?2 WHERE rowid=?3"
    } else {
        "UPDATE items SET partial=?1,changed=?2 WHERE rowid=?3"
    })?;
    let mut delete = db.prepare("DELETE FROM items WHERE rowid=?")?;
    let mut hits = 0;
    while done < total {
        checkpoint(c)?;
        let mut jobs: Vec<_> = read
            .query_map([last], |r| {
                Ok(Job {
                    row: r.get(0)?,
                    e: entry(r)?,
                    partial: r.get::<_, Option<Digest>>(7)?.unwrap_or_default(),
                    stamp: r.get::<_, Option<i64>>(8)?.unwrap_or_default(),
                    hit: None,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let Some(end) = jobs.last() else { break };
        last = end.row;
        if full {
            for j in &mut jobs {
                j.hit = cache::lookup(db, &j.e, j.stamp, j.partial)?;
                hits += usize::from(j.hit.is_some());
            }
        }
        let results: Vec<Result<(Digest, i64)>> = pool.install(|| {
            jobs.par_iter()
                .map(|j| {
                    checkpoint(c)?;
                    if full {
                        Ok((hashing::full(&j.e, j.stamp, j.hit, c)?, j.stamp))
                    } else {
                        hashing::partial(&j.e, c)
                    }
                })
                .collect()
        });
        checkpoint(c)?;
        let tx = db.unchecked_transaction()?;
        for (job, res) in jobs.into_iter().zip(results) {
            match res {
                Ok((digest, stamp)) => {
                    update.execute(params![digest, stamp, job.row])?;
                    if full && job.hit.is_none() {
                        cache::save(db, &job.e, stamp, job.partial, digest)?;
                    }
                }
                Err(e) => {
                    issue(c, &job.e.path, e);
                    delete.execute([job.row])?;
                }
            }
            done += 1;
        }
        tx.commit()?;
        let ratio = done as f32 / total as f32;
        c.progress.lock().unwrap().fraction = if full {
            0.4 + ratio * 0.35
        } else {
            0.2 + ratio * 0.2
        };
    }
    if full {
        logging::log(&format!("Попаданий в кеш BLAKE3: {hits} из {total}"));
    }
    Ok(())
}
fn confirm(db: &Connection, c: &Control) -> Result<Vec<Group>> {
    let total = count(db, c)?;
    let mut out: Vec<Group> = Vec::new();
    let mut statement = db.prepare("SELECT rowid,* FROM items ORDER BY size,digest")?;
    let mut rows = statement.query([])?;
    let mut last = None;
    let mut representatives: Vec<(Entry, i64, Option<usize>)> = Vec::new();
    let mut done = 0;
    while let Some(row) = rows.next()? {
        checkpoint(c)?;
        let file = entry(row)?;
        let stamp = row.get::<_, i64>(8)?;
        let key = (file.size, row.get::<_, Digest>(9)?);
        if last != Some(key) {
            representatives.clear();
            last = Some(key)
        }
        let mut keep = true;
        let mut pos = 0;
        while pos < representatives.len() {
            checkpoint(c)?;
            let (rep, change, index) = &mut representatives[pos];
            match hashing::equal((rep, *change), (&file, stamp), c) {
                Ok(true) => {
                    let mut p = c.progress.lock().unwrap();
                    let i = index.get_or_insert_with(|| {
                        p.groups += 1;
                        out.push(Group {
                            files: vec![rep.clone()],
                        });
                        out.len() - 1
                    });
                    p.saved = p.saved.saturating_add(file.size);
                    out[*i].files.push(file.clone());
                    keep = false;
                    break;
                }
                Ok(false) => pos += 1,
                Err(e) => {
                    // An unplugged disk must not leave a growing list of invalid references.
                    if let Err(stale) = hashing::validated(rep, *change) {
                        issue(c, &rep.path, stale);
                        representatives.swap_remove(pos);
                    } else {
                        issue(
                            c,
                            &file.path,
                            format!("Сравнение с {}: {e}", rep.path.display()),
                        );
                        keep = false;
                        break;
                    }
                }
            }
        }
        if keep {
            representatives.push((file, stamp, None));
        }
        done += 1;
        let mut p = c.progress.lock().unwrap();
        p.checked = p.found - total + done;
        p.fraction = 0.75 + 0.25 * done as f32 / total as f32;
    }
    Ok(out)
}

pub fn scan(s: Settings, c: Arc<Control>, db: PathBuf) -> Result<Vec<Group>> {
    checkpoint(&c)?;
    stage(&c, "Обнаружение накопителей", 0.);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(scanner::workers(&s))
        .build()?;
    logging::log(&format!(
        "Потоков сканирования: {}",
        pool.current_num_threads()
    ));
    let db = cache::open(&db, c.clone())?;
    stage(&c, "Обход папок", 0.);
    let tx = db.unchecked_transaction()?;
    scanner::enumerate(&tx, &s, &c, &pool)?;
    tx.commit()?;
    stage(&c, "Группировка по размеру", 0.15);
    prune(&db, "by_size", "size")?;
    stage(&c, "Частичный хеш", 0.2);
    pass(&db, &c, &pool, false)?;
    prune(&db, "by_partial", "size,partial")?;
    stage(&c, "Полный хеш BLAKE3", 0.4);
    pass(&db, &c, &pool, true)?;
    prune(&db, "by_digest", "size,digest")?;
    stage(&c, "Побайтовая проверка", 0.75);
    let groups = confirm(&db, &c)?;
    checkpoint(&c)?;
    stage(&c, "Завершено", 1.);
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, File, OpenOptions},
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };
    use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};
    fn config(path: &Path) -> Settings {
        Settings {
            roots: vec![path.to_owned()],
            ..Settings::default()
        }
    }
    #[test]
    fn same_sample_different_middle_cache_and_change() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Фото №1 & тест");
        fs::create_dir(&root)?;
        let cache = temp.path().join("cache.db");
        let a = root.join("а.txt");
        let b = root.join("копия 🌃.xyz");
        let mut bytes = vec![54; 18000];
        fs::write(&a, &bytes)?;
        fs::write(&b, &bytes)?;
        let run = || -> Result<_> {
            let c = Arc::new(Control::default());
            let groups = scan(config(&root), c.clone(), cache.clone())?;
            let read = c.progress.lock().unwrap().bytes;
            Ok((groups, read))
        };
        let (cold, n1) = run()?;
        let (warm, n2) = run()?;
        assert_eq!((cold.len(), warm.len()), (1, 1));
        assert!(n2 <= n1);
        let snapshot = crate::security::snapshot(&b)?;
        let c = Control::default();
        let (_, stamp) = hashing::partial(&snapshot, &c)?;
        bytes[9000] = 81;
        fs::write(&b, &bytes)?;
        if stamp != 0 {
            assert!(hashing::full(&snapshot, stamp, None, &c).is_err());
        }
        assert!(run()?.0.is_empty());
        // Even an inconsistent cache mapping both files to one digest must not produce a group.
        Connection::open(&cache)?.execute("UPDATE hashes_v1 SET digest=zeroblob(32)", [])?;
        assert!(run()?.0.is_empty());
        Ok(())
    }
    fn make_sparse(path: &Path) -> Result<()> {
        let file = File::create_new(path)?;
        let mut n = 0;
        // SAFETY: only the newly created fixture is affected; this command needs no data buffers.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_SET_SPARSE,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut n,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        file.set_len(11u64 << 30)?;
        Ok(())
    }
    #[test]
    #[ignore = "Streams 44 GiB of logical data"]
    fn full_sparse_pair() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path().join("pair");
        fs::create_dir(&root)?;
        make_sparse(&root.join("a"))?;
        make_sparse(&root.join("b"))?;
        let c = Arc::new(Control::default());
        let groups = scan(config(&root), c.clone(), d.path().join("db"))?;
        assert_eq!(groups.len(), 1);
        assert_eq!(c.progress.lock().unwrap().bytes, (44u64 << 30) + 16384);
        Ok(())
    }
    #[test]
    fn long_paths() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path().join("long");
        let deep = root.join("я".repeat(150)).join("ю".repeat(150));
        fs::create_dir_all(&deep)?;
        fs::write(deep.join("a"), b"1")?;
        fs::write(deep.join("b"), b"1")?;
        assert_eq!(
            scan(config(&root), Arc::default(), d.path().join("db"))?.len(),
            1
        );
        Ok(())
    }
    #[test]
    fn sparse_over_10_gib() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("large");
        make_sparse(&path)?;
        let e = crate::security::snapshot(&path)?;
        assert_eq!(e.size, 11u64 << 30);
        let c = Control::default();
        hashing::partial(&e, &c)?;
        assert_eq!(c.progress.lock().unwrap().bytes, 8192);
        Ok(())
    }
    #[test]
    fn links_empty_locked_and_disappearing_root() -> Result<()> {
        let base = tempfile::tempdir()?;
        let dir = base.path().join("scan");
        fs::create_dir(&dir)?;
        let a = dir.join("origin");
        fs::write(&a, [])?;
        fs::hard_link(&a, dir.join("alias"))?;
        let b = dir.join("copy");
        fs::write(&b, [])?;
        let lock = OpenOptions::new().read(true).share_mode(0).open(&b)?;
        let run = || -> Result<_> {
            let c = Arc::new(Control::default());
            let g = scan(config(&dir), c.clone(), base.path().join("data"))?;
            let errors = c.progress.lock().unwrap().errors;
            Ok((g, errors))
        };
        let (g, n) = run()?;
        assert!(g.is_empty() && n > 0);
        drop(lock);
        let g = run()?.0;
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].files.len(), 2);
        fs::rename(&dir, base.path().join("gone"))?;
        let (g, n) = run()?;
        assert!(g.is_empty() && n > 0);
        Ok(())
    }
    #[test]
    fn junction_and_filters() -> Result<()> {
        use std::os::windows::process::CommandExt;
        let base = tempfile::tempdir()?;
        let dir = base.path().join("items");
        let sub = dir.join("excluded");
        fs::create_dir_all(&sub)?;
        let link = dir.join("loop");
        let result = std::process::Command::new("cmd.exe")
            .creation_flags(0x08000000)
            .current_dir(&dir)
            .args(["/d", "/c", "mklink", "/J", "loop", "."])
            .output()?;
        assert!(result.status.success());
        fs::write(dir.join("a"), b"1")?;
        fs::write(dir.join("b.ABC"), b"1")?;
        fs::write(sub.join("c"), b"1")?;
        let mut s = config(&dir);
        s.excluded.push(sub);
        s.extensions.push(".abc".into());
        let c = Arc::new(Control::default());
        let g = scan(s, c.clone(), base.path().join("cache"))?;
        let nested = Arc::new(Control::default());
        scan(
            config(&link.join("excluded")),
            nested.clone(),
            base.path().join("cache"),
        )?;
        assert_eq!(nested.progress.lock().unwrap().found, 0);
        assert!(nested.progress.lock().unwrap().errors > 0);
        fs::remove_dir(&link)?;
        assert!(g.is_empty());
        let progress = c.progress.lock().unwrap();
        assert_eq!(progress.found, 1);
        assert!(progress.errors > 0);
        Ok(())
    }
    #[test]
    fn pause_stop_restart() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let data = tmp.path().join("input");
        fs::create_dir(&data)?;
        fs::write(data.join("a"), b"abc")?;
        fs::write(data.join("b"), b"abc")?;
        let s = config(&data);
        let db = tmp.path().join("db");
        let c = Arc::new(Control::default());
        c.pause.store(true, Ordering::Relaxed);
        let ctl = c.clone();
        let paused = s.clone();
        let path = db.clone();
        let task = std::thread::spawn(move || scan(paused, ctl, path));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!task.is_finished());
        c.stop.store(true, Ordering::Relaxed);
        assert!(task.join().unwrap().is_err());
        assert_eq!(scan(s, Arc::new(Control::default()), db)?.len(), 1);
        Ok(())
    }
}
