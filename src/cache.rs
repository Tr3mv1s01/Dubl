use crate::{Control, Entry, duplicates::checkpoint, hashing::Digest};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::{path::Path, sync::Arc};

pub fn open(path: &Path, c: Arc<Control>) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.progress_handler(10000, Some(move || checkpoint(&c).is_err()));
    db.execute_batch("PRAGMA temp_store=FILE;
 PRAGMA cache_size=-8192;
 PRAGMA temp.cache_size=-8192;
 PRAGMA mmap_size=0;
 CREATE TABLE IF NOT EXISTS hashes_v1(id TEXT PRIMARY KEY,size INTEGER,born INTEGER,mtime INTEGER,changed INTEGER,partial BLOB,digest BLOB) WITHOUT ROWID;")?;
    Ok(db)
}
pub fn lookup(db: &Connection, e: &Entry, stamp: i64, partial: Digest) -> Result<Option<Digest>> {
    if stamp == 0 {
        return Ok(None);
    }
    let mut st=db.prepare_cached("SELECT digest FROM hashes_v1 WHERE id=? AND size=? AND born=? AND mtime=? AND changed=? AND partial=?")?;
    Ok(st
        .query_row(
            params![
                e.id,
                e.size,
                e.created as i64,
                e.modified as i64,
                stamp,
                partial
            ],
            |r| r.get(0),
        )
        .optional()?)
}
pub fn save(db: &Connection, e: &Entry, stamp: i64, partial: Digest, digest: Digest) -> Result<()> {
    if stamp != 0 {
        db.prepare_cached("INSERT OR REPLACE INTO hashes_v1 VALUES(?,?,?,?,?,?,?)")?
            .execute(params![
                e.id,
                e.size,
                e.created as i64,
                e.modified as i64,
                stamp,
                partial,
                digest
            ])?;
    }
    Ok(())
}
