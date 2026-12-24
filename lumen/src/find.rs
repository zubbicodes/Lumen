//! File search through the index Windows already keeps, so Lumen never scans the disk itself.
use crate::apps::hs;
use std::{ffi::c_void, sync::mpsc::*, time::Duration};
use windows::{Win32::System::{Com::*, Search::*}, core::*};

/// Runs on its own thread: answers the newest question, and lets go of the index when idle.
pub fn serve(rx: Receiver<String>, out: impl Fn(String, Vec<String>)) {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let mut db: Option<IDBCreateCommand> = None;
    loop {
        let mut q = match if db.is_some() { rx.recv_timeout(Duration::from_secs(30)) } else { rx.recv().map_err(|_| RecvTimeoutError::Disconnected) } {
            Ok(q) => q, Err(RecvTimeoutError::Timeout) => { db = None; continue; } Err(_) => return };
        std::thread::sleep(Duration::from_millis(70)); while let Ok(n) = rx.try_recv() { q = n; } // still typing
        if db.is_none() { match connect() { Ok(d) => db = Some(d), Err(e) => { crate::log(&format!("file search: {e}")); out(q, vec![]); continue; } } }
        let r = files(db.as_ref().unwrap(), &q).unwrap_or_else(|e| { crate::log(&format!("file search: {e}")); db = None; vec![] });
        out(q, r);
    }
}
fn connect() -> Result<IDBCreateCommand> { unsafe {
    const INIT: GUID = GUID::from_u128(0x2206CDB0_19C1_11D1_89E0_00C04FD7A829);
    let i: IDataInitialize = CoCreateInstance(&INIT, None, CLSCTX_INPROC_SERVER)?; let mut src = None;
    i.GetDataSource(None, CLSCTX_INPROC_SERVER.0, w!("Provider=Search.CollatorDSO;Extended Properties='Application=Windows'"), &IDBInitialize::IID, &mut src)?;
    let db: IDBInitialize = src.ok_or_else(Error::empty)?.cast()?; db.Initialize()?;
    db.cast::<IDBCreateSession>()?.CreateSession(None, &IDBCreateCommand::IID)?.cast()
} }
pub fn words(q: &str) -> Vec<String> { q.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect() }

#[repr(C)]
struct Row { status: u32, len: usize, text: [u16; 600] }
const ROWS: usize = 60;
fn files(db: &IDBCreateCommand, q: &str) -> Result<Vec<String>> { unsafe {
    let w = words(q); if w.iter().map(|w| w.chars().count()).max().unwrap_or(0) < 2 { return Ok(vec![]); }
    let cond: String = w.iter().map(|w| format!(" AND CONTAINS(System.FileName, '\"{w}*\"')")).collect(); // words hold letters and digits only
    let c: ICommandText = db.CreateCommand(None, &ICommandText::IID)?.cast()?;
    const SQL: GUID = GUID::from_u128(0xC8B521FB_5CF3_11CE_ADE5_00AA0044773D);
    c.SetCommandText(&SQL, &hs(&format!("SELECT TOP {ROWS} System.ItemPathDisplay FROM SystemIndex WHERE SCOPE='file:'{cond} AND NOT System.ItemPathDisplay LIKE '%\\.%' AND NOT System.ItemPathDisplay LIKE '%\\node_modules\\%' ORDER BY System.DateModified DESC")))?;
    let mut rs = None; c.Execute(None, &IRowset::IID, None, None, Some(&mut rs))?;
    let rs: IRowset = rs.ok_or_else(Error::empty)?.cast()?; let ac: IAccessor = rs.cast()?;
    let b = DBBINDING { iOrdinal: 1, obStatus: 0, obLength: std::mem::offset_of!(Row, len), obValue: std::mem::offset_of!(Row, text), dwPart: 1 | 2 | 4, cbMaxLen: 1200, wType: 130, ..Default::default() };
    let mut h = HACCESSOR::default(); ac.CreateAccessor(2, 1, &b, 0, &mut h, None)?;
    let mut out = vec![]; let mut row = Box::new(Row { status: 0, len: 0, text: [0; 600] });
    loop {
        let (mut n, mut ids, mut p) = (0usize, [0usize; ROWS], [std::ptr::null_mut(); ROWS]); p[0] = ids.as_mut_ptr();
        rs.GetNextRows(0, 0, &mut n, &mut p)?; if n == 0 { break; }
        for id in &ids[..n] {
            if rs.GetData(*id, h, &mut *row as *mut Row as *mut c_void).is_ok() && row.status == 0 { out.push(String::from_utf16_lossy(&row.text[..(row.len / 2).min(599)])); }
        }
        rs.ReleaseRows(n, ids.as_ptr(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut())?;
    }
    let _ = ac.ReleaseAccessor(h, None);
    out.retain(|p| !["\\appdata\\", "\\target\\", "\\__pycache__\\", "\\$recycle.bin\\"].iter().any(|x| p.to_lowercase().contains(x)));
    let first = w[0].clone(); out.sort_by_key(|p| !p.rsplit('\\').next().unwrap_or("").to_lowercase().starts_with(&first)); // stable: newest first within each group
    out.truncate(6); Ok(out)
} }
/// `--find <words>`: time a file search and log how many hits came back.
pub fn probe(q: &str) {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let t = std::time::Instant::now(); let db = connect(); let c = t.elapsed();
    for _ in 0..2 { let t = std::time::Instant::now(); let r = db.clone().and_then(|d| files(&d, q)); crate::log(&format!("find: connect {c:?}, query {:?}: {:?}", t.elapsed(), r.map(|v| v.len()))); }
}
