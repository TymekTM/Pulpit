//! SQLite access for `~/pulpitApp/database.db`, atomic writes, shared HTTP agent,
//! and one-time legacy Deckboard data migration.

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Params, Row, ToSql};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};
use thiserror::Error;

#[derive(Error, Debug)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("database file not found: {0}")]
    NotFound(PathBuf),
    #[error("serialization error: {0}")]
    Serialize(String),
    #[error("malformed data: {0}")]
    Corrupt(String),
    #[error(
        "database {0} uses write-ahead logging, but its -wal/-shm files are missing and could not be created: \
         make the data directory writable, or copy the files over from a running desktop"
    )]
    ReadOnlyWal(PathBuf),
}
pub type Result<T> = std::result::Result<T, DbError>;
pub const MAX_BOARD_DIM: i64 = 32;

pub fn clamp_placement(
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    width: i64,
    height: i64,
) -> (i64, i64, i64, i64) {
    let (mw, mh) = (
        width.clamp(1, MAX_BOARD_DIM),
        height.clamp(1, MAX_BOARD_DIM),
    );
    let (w, h) = (w.clamp(1, mw), h.clamp(1, mh));
    (x.clamp(0, mw - w), y.clamp(0, mh - h), w, h)
}

const fn sql_col(f: &'static str) -> &'static str {
    match f.as_bytes() {
        b"kind" => "type",
        b"order" => "\"order\"",
        _ => f,
    }
}

trait SqlRow: Sized {
    const TABLE: &'static str;
    const COLS: &'static [&'static str];
    fn id(&self) -> &i64;
    fn params(&self) -> Vec<&dyn ToSql>;
    fn map(r: &Row<'_>) -> rusqlite::Result<Self>;
}

macro_rules! define_sql_row {
    ($name:ident, $table:literal, [ $( $(#[$attr:meta])* $field:ident : $ty:ty => $read:expr ),+ $(,)? ]) => {
        #[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
        #[serde(default)]
        pub struct $name { pub id: i64, $( $(#[$attr])* pub $field: $ty, )+ }
        impl SqlRow for $name {
            const TABLE: &'static str = $table;
            const COLS: &'static [&'static str] = &[ $( sql_col(stringify!($field)), )+ ];
            fn id(&self) -> &i64 { &self.id }
            fn params(&self) -> Vec<&dyn ToSql> { vec![ $( &self.$field as &dyn ToSql, )+ ] }
            fn map(r: &Row<'_>) -> rusqlite::Result<Self> {
                let mut i = 0usize;
                let mut next = || { let c = i; i += 1; c };
                Ok(Self { id: col_raw(r, next())?, $( $field: ($read)(r, next())?, )+ })
            }
        }
    };
}

fn col_raw<T: rusqlite::types::FromSql>(r: &Row<'_>, i: usize) -> rusqlite::Result<T> {
    r.get(i)
}
fn col_opt_int(r: &Row<'_>, i: usize) -> rusqlite::Result<Option<i64>> {
    use rusqlite::types::Value as V;
    Ok(match r.get::<_, Option<V>>(i)? {
        Some(V::Integer(n)) => Some(n),
        Some(V::Real(n)) => Some(n as i64),
        Some(V::Text(s)) => s.trim().parse().ok(),
        _ => None,
    })
}
fn col_int(d: i64) -> impl Fn(&Row<'_>, usize) -> rusqlite::Result<i64> {
    move |r, i| Ok(col_opt_int(r, i)?.unwrap_or(d))
}
fn col_str(d: &'static str) -> impl Fn(&Row<'_>, usize) -> rusqlite::Result<String> {
    move |r, i| Ok(r.get::<_, Option<String>>(i)?.unwrap_or_else(|| d.into()))
}

define_sql_row!(BoardRow, "Boards", [
    name: String => col_str(""),
    background: String => col_str(""),
    layout: i64 => col_int(6),
    image: String => col_str(""),
    #[serde(deserialize_with = "de_lenient_int")] sort: i64 => col_int(0),
    #[serde(rename = "type")] kind: String => col_str("buttons"),
    args: Option<String> => col_raw,
    order: i64 => col_int(0),
    width: i64 => col_int(4),
    height: i64 => col_int(3),
    converted: i64 => col_int(1),
]);

define_sql_row!(ButtonRow, "Shortcuts", [
    board_id: i64 => col_raw,
    #[serde(rename = "type")] kind: String => col_str(""),
    command: Option<String> => col_raw,
    title: Option<String> => col_raw,
    title_position: i64 => col_int(0),
    title_color: Option<String> => col_raw,
    title_box_color: Option<String> => col_raw,
    color: Option<String> => col_raw,
    icon_color: Option<String> => col_raw,
    icon_color2: Option<String> => col_raw,
    border_color: Option<String> => col_raw,
    shape: i64 => col_int(0),
    icon: Option<String> => col_raw,
    img: Option<String> => col_raw,
    img2: Option<String> => col_raw,
    icon2: Option<String> => col_raw,
    color2: Option<String> => col_raw,
    shape2: i64 => col_int(0),
    border_color2: Option<String> => col_raw,
    title_position2: i64 => col_int(0),
    title_box_color2: Option<String> => col_raw,
    title_color2: Option<String> => col_raw,
    position: Option<i64> => col_opt_int,
    position2: i64 => col_int(0),
    mode: String => col_str("button"),
    x: Option<i64> => col_opt_int,
    y: Option<i64> => col_opt_int,
    w: i64 => col_int(1),
    h: i64 => col_int(1),
    options: Option<String> => col_raw,
]);

fn select_sql<R: SqlRow>(tail: &str, strip: bool) -> String {
    let cols: Vec<_> = R::COLS
        .iter()
        .map(|&c| match c {
            "\"order\"" => "COALESCE(\"order\",0)",
            "img" if strip => "'' AS img",
            "img2" if strip => "'' AS img2",
            _ => c,
        })
        .collect();
    format!("SELECT id,{} FROM {} {tail}", cols.join(","), R::TABLE)
}

fn save_row<R: SqlRow>(conn: &Connection, row: &R, update: bool) -> Result<i64> {
    let mut vals = row.params();
    if update {
        let set: Vec<_> = R::COLS
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c}=?{}", i + 1))
            .collect();
        vals.push(row.id());
        let sql = format!(
            "UPDATE {} SET {} WHERE id=?{}",
            R::TABLE,
            set.join(","),
            vals.len()
        );
        conn.prepare_cached(&sql)?.execute(vals.as_slice())?;
        Ok(*row.id())
    } else {
        let ph: Vec<_> = (1..=R::COLS.len()).map(|i| format!("?{i}")).collect();
        let sql = format!(
            "INSERT INTO {} ({}) VALUES ({})",
            R::TABLE,
            R::COLS.join(","),
            ph.join(",")
        );
        conn.prepare_cached(&sql)?.execute(vals.as_slice())?;
        Ok(conn.last_insert_rowid())
    }
}

/// Connection tuning for the two writable opens. `busy_timeout` leads: moving
/// a database into WAL takes a brief exclusive lock, so a reader in another
/// process (the headless server) is waited out instead of failing the open.
/// WAL then lets that read-only server keep serving while the editor writes,
/// `synchronous=NORMAL` is its safe pairing (a crash loses nothing committed;
/// only a power cut can drop the last transactions), and a 16 MiB page cache
/// with in-memory temp tables keeps the multi-MB board images in RAM instead
/// of re-reading them for every query. `:memory:` databases report their
/// journal mode as `memory` and accept the rest unchanged.
const RW_TUNING: &str = "PRAGMA busy_timeout=5000;\
     PRAGMA journal_mode=WAL;\
     PRAGMA synchronous=NORMAL;\
     PRAGMA cache_size=-16000;\
     PRAGMA temp_store=MEMORY;";
/// A read-only connection keeps whatever journal mode the writer persisted
/// in the file; it only waits out the writer's locks and caches the same way.
const RO_TUNING: &str = "PRAGMA busy_timeout=5000;PRAGMA cache_size=-16000;";
/// Every board read goes through `Shortcuts.board_id`; databases created
/// before the index existed get it on open, not only on schema creation.
const INDEX_SHORTCUTS_BOARD: &str =
    "CREATE INDEX IF NOT EXISTS idx_shortcuts_board_id ON Shortcuts(board_id)";

/// SQLite keeps the journal mode in the database header: bytes 18 and 19
/// are both 2 only for a WAL database.
fn is_wal_database(path: &Path) -> bool {
    use std::io::Read as _;
    std::fs::File::open(path)
        .and_then(|mut f| {
            let mut h = [0u8; 20];
            f.read_exact(&mut h).map(|()| h)
        })
        .is_ok_and(|h| h[18] == 2 && h[19] == 2)
}

/// A WAL database is read through its `-wal` and `-shm` sidecars; a reader
/// that finds them gone has to create them, which needs a writable directory.
fn wal_sidecars_missing(path: &Path) -> bool {
    !(sibling(path, "-wal").exists() && sibling(path, "-shm").exists())
}

#[derive(Debug)]
pub struct Db {
    conn: Connection,
    read_only: bool,
}

impl Db {
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }
    pub fn open_read_only(path: Option<&Path>) -> Result<Db> {
        let path = path.map(Path::to_path_buf).unwrap_or_else(default_db_path);
        if !path.exists() {
            return Err(DbError::NotFound(path));
        }
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        // `cache_size` reads page 1, so a database this connection cannot
        // open properly fails here, at startup, rather than at the first query.
        conn.execute_batch(RO_TUNING).map_err(|e| {
            if is_wal_database(&path) && wal_sidecars_missing(&path) {
                DbError::ReadOnlyWal(path.clone())
            } else {
                DbError::Sqlite(e)
            }
        })?;
        tracing::info!(path = %path.display(), "opened pulpitApp database (read-only)");
        Ok(Db {
            conn,
            read_only: true,
        })
    }
    pub fn open_or_create(path: &Path) -> Result<Db> {
        let conn = Connection::open(path)?;
        conn.execute_batch(RW_TUNING)?;
        create_schema(&conn)?;
        Ok(Db {
            conn,
            read_only: false,
        })
    }
    pub fn open_read_write(path: Option<&Path>) -> Result<Db> {
        let path = path.map(Path::to_path_buf).unwrap_or_else(default_db_path);
        let fresh = !path.exists();
        if fresh {
            if let Some(p) = path.parent() {
                let _ = std::fs::create_dir_all(p);
            }
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | if fresh {
                OpenFlags::SQLITE_OPEN_CREATE
            } else {
                OpenFlags::empty()
            };
        let conn = Connection::open_with_flags(&path, flags)?;
        conn.execute_batch(RW_TUNING)?;
        let q = "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='Boards')";
        if !conn.query_row(q, [], |r| r.get::<_, bool>(0))? {
            create_schema(&conn)?;
        }
        conn.execute_batch(INDEX_SHORTCUTS_BOARD)?;
        tracing::info!(path = %path.display(), "opened pulpitApp database (read-write)");
        Ok(Db {
            conn,
            read_only: false,
        })
    }

    fn list_with<R: SqlRow>(&self, tail: &str, p: impl Params, strip: bool) -> Result<Vec<R>> {
        let mut s = self.conn.prepare_cached(&select_sql::<R>(tail, strip))?;
        let rows = s.query_map(p, R::map)?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
    fn list<R: SqlRow>(&self, tail: &str, p: impl Params) -> Result<Vec<R>> {
        self.list_with(tail, p, false)
    }
    fn one<R: SqlRow>(&self, tail: &str, p: impl Params, strip: bool) -> Result<Option<R>> {
        let mut s = self.conn.prepare_cached(&select_sql::<R>(tail, strip))?;
        Ok(s.query_row(p, R::map).optional()?)
    }
    fn exec(&self, sql: &str, p: impl Params) -> Result<()> {
        self.conn.execute(sql, p)?;
        Ok(())
    }

    pub fn get_boards(&self) -> Result<Vec<BoardRow>> {
        self.list("ORDER BY COALESCE(\"order\",0),id", [])
    }
    pub fn get_board(&self, id: i64) -> Result<Option<BoardRow>> {
        self.one("WHERE id=?1", [id], false)
    }
    /// `id -> name` without the `Boards.image` blobs: what a board-switch
    /// tile's title and a delta need, at a fraction of `get_boards()`.
    pub fn get_board_names(&self) -> Result<HashMap<i64, String>> {
        let mut s = self.conn.prepare_cached("SELECT id,name FROM Boards")?;
        let rows = s.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(|(id, name)| (id, name.unwrap_or_default()))
            .collect())
    }
    /// `(width, height)` of one board, read with the same lenient defaults
    /// as `BoardRow` (`NULL`, `''` or junk fall back to the 4x3 size), for
    /// callers that only need a board's size.
    pub fn get_board_dims(&self, id: i64) -> Result<Option<(i64, i64)>> {
        let (rw, rh) = (col_int(4), col_int(3));
        Ok(self
            .conn
            .query_row("SELECT width,height FROM Boards WHERE id=?1", [id], |r| {
                Ok((rw(r, 0)?, rh(r, 1)?))
            })
            .optional()?)
    }
    pub fn get_buttons_by_board(&self, board_id: i64) -> Result<Vec<ButtonRow>> {
        self.list("WHERE board_id=?1 ORDER BY rowid", [board_id])
    }
    pub fn get_buttons_grouped(&self) -> Result<HashMap<i64, Vec<ButtonRow>>> {
        let mut out: HashMap<i64, Vec<ButtonRow>> = HashMap::new();
        for b in self.list::<ButtonRow>("ORDER BY rowid", [])? {
            out.entry(b.board_id).or_default().push(b);
        }
        Ok(out)
    }
    pub fn get_button(&self, id: i64) -> Result<Option<ButtonRow>> {
        self.one("WHERE id=?1", [id], false)
    }
    pub fn all_button_ids(&self) -> Result<Vec<i64>> {
        let mut s = self
            .conn
            .prepare_cached("SELECT id FROM Shortcuts ORDER BY id")?;
        let rows = s
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
    pub fn get_button_meta(&self, id: i64) -> Result<Option<ButtonRow>> {
        self.one("WHERE id=?1", [id], true)
    }
    /// Every button row across all boards without `img`/`img2` blobs.
    pub fn get_all_buttons_meta(&self) -> Result<Vec<ButtonRow>> {
        self.list_with("ORDER BY rowid", [], true)
    }
    pub fn insert_board(&self, name: &str, bg: &str, w: i64, h: i64) -> Result<i64> {
        let q = "SELECT COALESCE(MAX(COALESCE(\"order\",0)),-1)+1 FROM Boards";
        let next: i64 = self.conn.query_row(q, [], |r| r.get(0))?;
        let ins = "INSERT INTO Boards (name,background,width,height,converted,\"order\") VALUES (?1,?2,?3,?4,1,?5)";
        self.exec(ins, params![name, bg, w, h, next])?;
        Ok(self.conn.last_insert_rowid())
    }
    pub fn insert_board_full(&self, row: &BoardRow) -> Result<i64> {
        save_row(&self.conn, row, false)
    }
    pub fn with_transaction<T>(&self, f: impl FnOnce(&DbTx<'_>) -> Result<T>) -> Result<T> {
        let tx = self.conn.unchecked_transaction()?;
        let out = f(&DbTx { conn: &tx })?;
        tx.commit()?;
        Ok(out)
    }
    pub fn update_board(&self, board: &BoardRow) -> Result<()> {
        self.with_transaction(|tx| {
            save_row(tx.conn, board, true)?;
            tx.clamp_board_tiles(board.id, board.width, board.height)
        })
    }
    pub fn set_board_order(&self, ordered_ids: &[i64]) -> Result<Vec<i64>> {
        self.with_transaction(|tx| {
            let mut changed = Vec::new();
            let q = "SELECT COALESCE(\"order\",0) FROM Boards WHERE id=?1";
            for (i, id) in ordered_ids.iter().enumerate() {
                let idx = i as i64;
                if tx.conn.query_row(q, [id], |r| r.get(0)).unwrap_or(Some(-1)) != Some(idx) {
                    tx.conn.execute(
                        "UPDATE Boards SET \"order\"=?1 WHERE id=?2",
                        params![idx, id],
                    )?;
                    if tx.conn.changes() > 0 {
                        changed.push(*id);
                    }
                }
            }
            Ok(changed)
        })
    }
    pub fn delete_board(&self, id: i64) -> Result<()> {
        self.with_transaction(|tx| {
            tx.conn
                .execute("DELETE FROM Shortcuts WHERE board_id=?1", [id])?;
            tx.conn.execute("DELETE FROM Boards WHERE id=?1", [id])?;
            Ok(())
        })
    }
    pub fn insert_button(&self, row: &ButtonRow) -> Result<i64> {
        save_row(&self.conn, row, false)
    }
    pub fn update_button(&self, row: &ButtonRow) -> Result<()> {
        save_row(&self.conn, row, true).map(|_| ())
    }
    pub fn update_button_board_and_geometry(
        &self,
        id: i64,
        bid: i64,
        x: i64,
        y: i64,
        w: i64,
        h: i64,
    ) -> Result<()> {
        let sql = "UPDATE Shortcuts SET board_id=?1,x=?2,y=?3,w=?4,h=?5 WHERE id=?6";
        self.exec(sql, params![bid, x, y, w, h, id])
    }
    pub fn update_button_geometry(&self, id: i64, x: i64, y: i64, w: i64, h: i64) -> Result<()> {
        self.exec(
            "UPDATE Shortcuts SET x=?1,y=?2,w=?3,h=?4 WHERE id=?5",
            params![x, y, w, h, id],
        )
    }
    pub fn delete_button(&self, id: i64) -> Result<()> {
        self.exec("DELETE FROM Shortcuts WHERE id=?1", [id])
    }
    pub fn clear_board(&self, board_id: i64) -> Result<()> {
        self.exec("DELETE FROM Shortcuts WHERE board_id=?1", [board_id])
    }
}

pub struct DbTx<'a> {
    conn: &'a Connection,
}
impl DbTx<'_> {
    pub fn insert_board_full(&self, row: &BoardRow) -> Result<i64> {
        save_row(self.conn, row, false)
    }
    pub fn insert_button(&self, row: &ButtonRow) -> Result<i64> {
        save_row(self.conn, row, false)
    }
    pub fn clamp_board_tiles(&self, board_id: i64, width: i64, height: i64) -> Result<()> {
        let q = "SELECT id,COALESCE(x,0),COALESCE(y,0),COALESCE(w,1),COALESCE(h,1) FROM Shortcuts WHERE board_id=?1";
        let mut s = self.conn.prepare(q)?;
        let rows = s.query_map([board_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        let outside: Vec<_> = rows
            .filter_map(|r| {
                let (id, x, y, w, h): (i64, i64, i64, i64, i64) = r.ok()?;
                let c = clamp_placement(x, y, w, h, width, height);
                (c != (x, y, w, h)).then_some((id, c.0, c.1, c.2, c.3))
            })
            .collect();
        drop(s);
        let u = "UPDATE Shortcuts SET x=?1,y=?2,w=?3,h=?4 WHERE id=?5";
        for (id, x, y, w, h) in outside {
            self.conn.execute(u, params![x, y, w, h, id])?;
        }
        Ok(())
    }
}

fn de_lenient_int<'de, D: serde::Deserializer<'de>>(de: D) -> std::result::Result<i64, D::Error> {
    match <serde_json::Value as serde::Deserialize>::deserialize(de)? {
        serde_json::Value::Number(n) => Ok(n.as_i64().unwrap_or(0)),
        _ => Ok(0),
    }
}

fn create_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS Boards (\
            id integer Primary key AUTOINCREMENT,name text,background text default '#2c3e50',\
            layout integer default 6,image text default '',sort text default '',\
            type text default 'buttons',args text default null,\"order\" integer default 0,\
            width integer default 4,height integer default 3,converted integer default 1);\
         CREATE TABLE IF NOT EXISTS Shortcuts (\
            id integer primary key autoincrement,board_id int,title text,img text,type text,\
            command TEXT,position int,title_position integer default 0,\
            title_color text default '#ffffff',title_box_color text default '',\
            color text default '',icon_color text default '',icon_color2 text default '',\
            border_color text default '',shape integer default 0,icon text default null,\
            img2 text default '',icon2 text default null,color2 text default '',\
            shape2 integer default 0,border_color2 text default '',\
            title_position2 integer default 0,title_box_color2 text default '',\
            title_color2 text default '',position2 integer default 0,mode text default 'button',\
            x integer default null,y integer default null,w integer default 1,h integer default 1,\
            options text default null);",
    )?;
    conn.execute_batch(INDEX_SHORTCUTS_BOARD)
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(std::ffi::OsString::from)
        .unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let tmp = sibling(path, ".tmp");
    let res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

pub fn http_agent(global_timeout: Duration, status_as_error: bool) -> ureq::Agent {
    http_agent_insecure(global_timeout, status_as_error, false)
}
pub fn http_agent_insecure(
    global_timeout: Duration,
    status_as_error: bool,
    insecure: bool,
) -> ureq::Agent {
    let mut cfg = ureq::Agent::config_builder()
        .timeout_global(Some(global_timeout))
        .http_status_as_error(status_as_error)
        .user_agent(concat!("pulpit/", env!("CARGO_PKG_VERSION")));
    if insecure {
        cfg = cfg.tls_config(
            ureq::tls::TlsConfig::builder()
                .disable_verification(true)
                .build(),
        );
    }
    cfg.build().new_agent()
}

pub fn default_db_path() -> PathBuf {
    data_dir().join("database.db")
}
pub fn data_dir() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let target = home.join("pulpitApp");
    migrate_legacy_data(&home.join("deckboard"), &target);
    target
}

const LEGACY_ITEMS: &str = "database.db settings.json editor.json devices.json extensions assets database.db-wal database.db-shm";

fn migrate_legacy_data(legacy: &Path, target: &Path) {
    if target.exists() || !legacy.is_dir() {
        return;
    }
    let staging = sibling(target, ".migrating");
    if let Err(e) = std::fs::create_dir_all(&staging) {
        tracing::warn!(error = %e, "cannot create migration staging dir");
        return;
    }
    let mut copied = Vec::new();
    for name in LEGACY_ITEMS.split(' ') {
        let (from, to) = (legacy.join(name), staging.join(name));
        if to.exists() {
            continue;
        }
        let ok = if from.is_dir() {
            copy_tree(&from, &to).is_ok()
        } else {
            from.is_file() && std::fs::copy(&from, &to).is_ok()
        };
        if ok {
            copied.push(name);
        } else if from.exists() {
            tracing::warn!(item = name, "legacy migration could not copy item");
        }
    }
    match std::fs::rename(&staging, target) {
        Ok(()) => {
            tracing::info!(from = %legacy.display(), to = %target.display(), migrated = ?copied, "migrated legacy Deckboard data")
        }
        Err(e) => tracing::warn!(error = %e, "cannot finalize legacy migration; will resume"),
    }
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let d = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_tree(&e.path(), &d)?;
        } else {
            std::fs::copy(e.path(), d)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_db() -> (tempfile::TempDir, Db) {
        let d = tempfile::tempdir().unwrap();
        let db = Db::open_or_create(&d.path().join("t.db")).unwrap();
        (d, db)
    }
    fn btn(board_id: i64, x: i64, y: i64) -> ButtonRow {
        ButtonRow {
            board_id,
            kind: "url".into(),
            command: Some("https://example.com".into()),
            title: Some("Example".into()),
            title_position: 1,
            shape: 1,
            icon: Some("fas link".into()),
            img: Some("data:image/png;base64,AAA".into()),
            mode: "button".into(),
            x: Some(x),
            y: Some(y),
            w: 2,
            h: 1,
            options: Some("--flag".into()),
            ..Default::default()
        }
    }
    fn seed(leg: &Path) {
        fs::create_dir_all(leg.join("extensions/pkg")).unwrap();
        fs::create_dir_all(leg.join("logs")).unwrap();
        for (p, b) in [
            ("database.db", "db"),
            ("settings.json", "{}"),
            ("editor.json", "{}"),
            ("devices.json", "[]"),
            ("extensions/pkg/index.js", "module.exports"),
            ("logs/old.log", "x"),
        ] {
            fs::write(leg.join(p), b).unwrap();
        }
    }
    fn rd(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    #[test]
    fn legacy_migration_all_paths() {
        let h = tempfile::tempdir().unwrap();
        let (leg, tgt) = (h.path().join("deckboard"), h.path().join("pulpitApp"));
        migrate_legacy_data(&leg, &tgt);
        assert!(!tgt.exists());
        seed(&leg);
        fs::write(leg.join("database.db-wal"), "wal").unwrap();
        fs::write(leg.join("database.db-shm"), "shm").unwrap();
        migrate_legacy_data(&leg, &tgt);
        for (p, w) in [
            ("database.db", "db"),
            ("database.db-wal", "wal"),
            ("database.db-shm", "shm"),
            ("extensions/pkg/index.js", "module.exports"),
        ] {
            assert_eq!(rd(&tgt.join(p)), w);
        }
        assert!(!tgt.join("logs").exists());
        fs::write(tgt.join("database.db"), "newer").unwrap();
        migrate_legacy_data(&leg, &tgt);
        assert_eq!(rd(&tgt.join("database.db")), "newer");

        let h2 = tempfile::tempdir().unwrap();
        let (l2, t2, s2) = (
            h2.path().join("deckboard"),
            h2.path().join("pulpitApp"),
            h2.path().join("pulpitApp.migrating"),
        );
        seed(&l2);
        fs::create_dir_all(&s2).unwrap();
        fs::copy(l2.join("database.db"), s2.join("database.db")).unwrap();
        migrate_legacy_data(&l2, &t2);
        assert_eq!(rd(&t2.join("settings.json")), "{}");
        assert!(!s2.exists());
    }

    #[test]
    fn board_crud_order_clamp_and_atomic_delete() {
        let (_d, db) = temp_db();
        let a = db.insert_board("First", "#2c3e50", 8, 8).unwrap();
        let b = db.insert_board("Second", "#2c3e50", 4, 3).unwrap();
        let c = db.insert_board("Third", "#2c3e50", 4, 3).unwrap();
        let bs = db.get_boards().unwrap();
        assert_eq!((bs.len(), bs[1].order), (3, bs[0].order + 1));

        assert_eq!(db.set_board_order(&[c, a, b]).unwrap().len(), 3);
        assert_eq!(db.set_board_order(&[c, b, a]).unwrap(), [b, a]);
        assert!(db.set_board_order(&[c, b, a]).unwrap().is_empty());
        assert!(db.set_board_order(&[c, b, a, 999]).unwrap().is_empty());
        let ids: Vec<_> = db.get_boards().unwrap().into_iter().map(|r| r.id).collect();
        assert_eq!(ids, [c, b, a]);

        let fits = db.insert_button(&btn(a, 1, 1)).unwrap();
        let hangs = db.insert_button(&btn(a, 5, 3)).unwrap();
        let mut big = btn(a, 2, 2);
        (big.w, big.h) = (20, 2);
        let huge = db.insert_button(&big).unwrap();
        let mut upd = db.get_board(a).unwrap().unwrap();
        (upd.name, upd.width, upd.height) = ("Renamed".into(), 4, 3);
        db.update_board(&upd).unwrap();
        let pos = |id| {
            let t = db.get_button(id).unwrap().unwrap();
            (t.x, t.y, t.w, t.h)
        };
        assert_eq!(pos(fits), (Some(1), Some(1), 2, 1));
        assert_eq!(pos(hangs), (Some(2), Some(2), 2, 1));
        assert_eq!(pos(huge), (Some(0), Some(1), 4, 2));

        db.insert_button(&btn(b, 0, 0)).unwrap();
        let trg = "CREATE TRIGGER veto BEFORE DELETE ON Boards BEGIN SELECT RAISE(ABORT,'x'); END";
        db.conn.execute(trg, []).unwrap();
        assert!(db.delete_board(a).is_err());
        db.conn.execute("DROP TRIGGER veto", []).unwrap();
        assert_eq!(db.get_buttons_by_board(a).unwrap().len(), 3);
        db.delete_board(a).unwrap();
        assert!(db.get_board(a).unwrap().is_none());
        assert!(db.get_buttons_by_board(a).unwrap().is_empty());
        db.clear_board(b).unwrap();
        assert!(db.get_buttons_by_board(b).unwrap().is_empty());
    }

    #[test]
    fn buttons_meta_grouped_and_lenient_legacy_rows() {
        let (_d, db) = temp_db();
        let a = db.insert_board("A", "#2c3e50", 4, 3).unwrap();
        let b = db.insert_board("B", "#2c3e50", 4, 3).unwrap();
        let mut row = btn(a, 1, 2);
        row.img2 = Some("data:image/png;base64,BBB".into());
        let id = db.insert_button(&row).unwrap();
        let full = db.get_button(id).unwrap().unwrap();
        let meta = db.get_button_meta(id).unwrap().unwrap();
        assert_eq!(
            (meta.img.as_deref(), meta.img2.as_deref()),
            (Some(""), Some(""))
        );
        assert_eq!(
            (meta.id, meta.kind, meta.x, meta.y),
            (full.id, full.kind.clone(), full.x, full.y)
        );
        assert!(db.get_button_meta(999).unwrap().is_none());

        let mut ed = full;
        (ed.kind, ed.color2) = ("key".into(), Some("#c0392b".into()));
        db.update_button(&ed).unwrap();
        db.update_button_geometry(id, 3, 1, 2, 2).unwrap();
        let m = db.get_button(id).unwrap().unwrap();
        assert_eq!(
            (m.kind.as_str(), m.color2.as_deref()),
            ("key", Some("#c0392b"))
        );
        assert_eq!((m.x, m.y, m.w, m.h), (Some(3), Some(1), 2, 2));

        let id2 = db.insert_button(&btn(a, 0, 0)).unwrap();
        db.insert_button(&btn(b, 0, 0)).unwrap();
        let grp = db.get_buttons_grouped().unwrap();
        assert_eq!(grp[&a].iter().map(|r| r.id).collect::<Vec<_>>(), [id, id2]);
        assert_eq!(grp[&b].len(), 1);
        db.delete_button(id).unwrap();
        db.delete_button(id2).unwrap();
        assert!(!db.get_buttons_grouped().unwrap().contains_key(&a));

        let bsql = "INSERT INTO Boards (name,layout,image,sort,\"order\",width,height,converted) VALUES ('Junk','','','7','','','','')";
        db.conn.execute(bsql, []).unwrap();
        let j = db
            .get_boards()
            .unwrap()
            .into_iter()
            .find(|r| r.name == "Junk")
            .unwrap();
        assert_eq!(
            (j.layout, j.width, j.height, j.order, j.converted, j.sort),
            (6, 4, 3, 0, 1, 7)
        );
        let ssql = "INSERT INTO Shortcuts (board_id,type,title_position,shape,position,position2,x,y,w,h) VALUES (?1,'url','3','','','2','','1','2','1')";
        db.conn.execute(ssql, [j.id]).unwrap();
        let r = &db.get_buttons_by_board(j.id).unwrap()[0];
        assert_eq!((r.title_position, r.shape, r.w, r.h), (3, 0, 2, 1));
        assert_eq!(
            (r.x, r.y, r.position, r.position2),
            (None, Some(1), None, 2)
        );
    }

    #[test]
    fn wal_tuning_index_on_open_and_lightweight_board_queries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let pragma = |db: &Db, name: &str| -> String {
            let v: rusqlite::types::Value = db
                .conn
                .query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
                .unwrap();
            match v {
                rusqlite::types::Value::Text(s) => s,
                rusqlite::types::Value::Integer(i) => i.to_string(),
                other => format!("{other:?}"),
            }
        };
        let has_index = |db: &Db| {
            db.conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='idx_shortcuts_board_id')",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap()
        };

        let db = Db::open_or_create(&path).unwrap();
        for (name, want) in [
            ("journal_mode", "wal"),
            ("synchronous", "1"),
            ("busy_timeout", "5000"),
            ("cache_size", "-16000"),
            ("temp_store", "2"),
        ] {
            assert_eq!(pragma(&db, name), want, "PRAGMA {name}");
        }
        let mem = Db::open_or_create(Path::new(":memory:")).unwrap();
        assert_eq!(pragma(&mem, "journal_mode"), "memory");
        drop(mem);
        assert!(has_index(&db));
        db.conn
            .execute("DROP INDEX idx_shortcuts_board_id", [])
            .unwrap();
        drop(db);

        // A database from before the index existed gets it on open.
        let db = Db::open_read_write(Some(&path)).unwrap();
        assert!(has_index(&db) && pragma(&db, "journal_mode") == "wal");

        let a = db.insert_board("First", "#2c3e50", 8, 5).unwrap();
        let b = db.insert_board("Second", "#2c3e50", 4, 3).unwrap();
        db.conn
            .execute(
                "UPDATE Boards SET image=?1 WHERE id=?2",
                params![format!("data:image/png;base64,{}", "A".repeat(1 << 20)), a],
            )
            .unwrap();
        db.conn
            .execute("INSERT INTO Boards (name) VALUES (NULL)", [])
            .unwrap();
        let unnamed = db.conn.last_insert_rowid();
        assert!(sibling(&path, "-wal").exists(), "writes land in the WAL");
        let names = HashMap::from([
            (a, "First".to_string()),
            (b, "Second".to_string()),
            (unnamed, String::new()),
        ]);
        assert_eq!(db.get_board_names().unwrap(), names);
        assert_eq!(db.get_board_dims(a).unwrap(), Some((8, 5)));
        assert_eq!(db.get_board_dims(b).unwrap(), Some((4, 3)));
        assert_eq!(db.get_board_dims(999).unwrap(), None);
        db.conn
            .execute("UPDATE Boards SET width='',height=NULL WHERE id=?1", [a])
            .unwrap();
        let row_dims = db.get_board(a).unwrap().map(|r| (r.width, r.height));
        assert_eq!(db.get_board_dims(a).unwrap(), row_dims);
        assert_eq!(row_dims, Some((4, 3)));

        // The headless server's read-only connection: same tuning limits, and
        // it sees rows that still live only in the WAL.
        let ro = Db::open_read_only(Some(&path)).unwrap();
        assert_eq!(pragma(&ro, "journal_mode"), "wal");
        assert_eq!(
            (pragma(&ro, "busy_timeout"), pragma(&ro, "cache_size")),
            ("5000".to_string(), "-16000".to_string())
        );
        assert!(has_index(&ro));
        assert_eq!(ro.get_board_names().unwrap(), names);
        assert_eq!(ro.get_board_dims(a).unwrap(), Some((4, 3)));
    }

    #[test]
    fn readonly_open_explains_missing_wal_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("database.db");
        let id = Db::open_read_write(Some(&path))
            .unwrap()
            .insert_board("First", "#2c3e50", 4, 3)
            .unwrap();
        // The last writer's clean close checkpoints and removes the sidecars.
        assert!(is_wal_database(&path) && wal_sidecars_missing(&path));
        let ro = Db::open_read_only(Some(&path)).unwrap();
        assert_eq!(ro.get_board_names().unwrap()[&id], "First");
        assert!(
            !wal_sidecars_missing(&path),
            "a reader with a writable directory creates them"
        );
        drop(ro);

        // Without a writable directory a read-only connection cannot open
        // the database at all; the error then names the fix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            for suffix in ["-wal", "-shm"] {
                std::fs::remove_file(sibling(&path, suffix)).unwrap();
            }
            let writable = std::fs::metadata(dir.path()).unwrap().permissions();
            let mut sealed = writable.clone();
            sealed.set_mode(writable.mode() & !0o222);
            std::fs::set_permissions(dir.path(), sealed).unwrap();
            let err = Db::open_read_only(Some(&path)).unwrap_err();
            std::fs::set_permissions(dir.path(), writable).unwrap();
            assert!(
                matches!(&err, DbError::ReadOnlyWal(p) if *p == path),
                "{err}"
            );
            let msg = err.to_string();
            assert!(
                msg.contains("-wal/-shm") && msg.contains("writable"),
                "{msg}"
            );
            assert!(wal_sidecars_missing(&path));
        }
    }

    #[test]
    fn open_modes_write_atomic_and_http_ua() {
        let rw = |p: &Path| Db::open_read_write(Some(p));
        let ro = Db::open_read_only(Some(Path::new("Z:/nope/p.db")));
        assert!(matches!(ro, Err(DbError::NotFound(_))));
        let dir = tempfile::tempdir().unwrap();
        let fresh = dir.path().join("fresh/database.db");
        rw(&fresh)
            .unwrap()
            .insert_board("First", "#2c3e50", 4, 3)
            .unwrap();
        assert_eq!(rw(&fresh).unwrap().get_boards().unwrap().len(), 1);

        let (empty, junk) = (dir.path().join("empty.db"), dir.path().join("junk.db"));
        fs::write(&empty, b"").unwrap();
        assert!(rw(&empty).unwrap().get_boards().unwrap().is_empty());
        fs::write(&junk, b"not sqlite").unwrap();
        assert!(matches!(rw(&junk), Err(DbError::Sqlite(_))));
        assert!(matches!(rw(&junk.join("p.db")), Err(DbError::Sqlite(_))));

        let cfg = dir.path().join("settings.json");
        fs::write(&cfg, "old").unwrap();
        write_atomic(&cfg, b"new").unwrap();
        assert_eq!(rd(&cfg), "new");
        assert!(!dir.path().join("settings.json.tmp").exists());

        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (mut s, mut buf) = (l.accept().unwrap().0, [0u8; 2048]);
            let n = std::io::Read::read(&mut s, &mut buf).unwrap();
            let _ =
                std::io::Write::write_all(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx");
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        let url = format!("http://{addr}/ua");
        let _ = http_agent(Duration::from_secs(10), true)
            .get(&url)
            .call()
            .unwrap()
            .body_mut()
            .read_to_string();
        let want = format!("user-agent: pulpit/{}", env!("CARGO_PKG_VERSION"));
        assert!(srv.join().unwrap().to_ascii_lowercase().contains(&want));
    }
}
