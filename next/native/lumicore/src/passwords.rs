//! Saved logins (the password manager), encrypted the way Firefox does it
//! (key4.db + logins.json), in `lumiweb.db`:
//!
//! - one random 256-bit **store key** encrypts every login: the user name and the
//!   password, each with AES-256-GCM, a fresh nonce, and the login's origin and the
//!   field's name as associated data (a record moved to another site or field no
//!   longer decrypts),
//! - the store key itself is kept wrapped (AES-256-GCM) with a key derived from the
//!   **primary password** by Argon2id. Without a primary password the empty one is
//!   used, as in Firefox: the store then opens by itself, and the encryption only
//!   keeps the logins out of plain sight (backups, a copied profile). With one, the
//!   logins cannot be read without it,
//! - the unwrapped store key lives only in memory, cleared on `ldb_pw_lock`.
//!
//! Origins are "scheme://host[:port]" (the default port left out), the unit logins
//! belong to; functions take a page URL and reduce it to its origin.
//!
//! Blob layout: version byte (1), 12-byte nonce, ciphertext with its 16-byte tag.

use std::cell::RefCell;
use std::ffi::c_char;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use rusqlite::{params, Connection, OptionalExtension};
use zeroize::{Zeroize, Zeroizing};

use crate::{give_set, now, text, with_db, ResultSet};

const BLOB_VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
const SALT_LEN: usize = 16;
/// Argon2id cost for new primary passwords (OWASP's 19 MiB, 2 passes); stored with
/// the key, so it can be raised later without breaking existing stores.
const MEMORY_KIB: u32 = 19 * 1024;
const PASSES: u32 = 2;
const WRAP_AAD: &[u8] = b"lumiweb store key";

/// `ldb_pw_state` bits.
pub const STATE_EXISTS: u32 = 1;
pub const STATE_PRIMARY: u32 = 2;
pub const STATE_UNLOCKED: u32 = 4;

/// `ldb_pw_check` answers.
pub const CHECK_LOCKED: u32 = 0;
pub const CHECK_NEW: u32 = 1;
pub const CHECK_SAVED: u32 = 2;
pub const CHECK_CHANGED: u32 = 3;

type Key = Zeroizing<[u8; KEY_LEN]>;

thread_local! {
    static STORE_KEY: RefCell<Option<Key>> = const { RefCell::new(None) };
    /// The last password handed to the UI (`ldb_pw_password`, `ldb_pw_generate`),
    /// wiped when replaced or on `ldb_pw_forget`.
    static SECRET: RefCell<Zeroizing<Vec<u8>>> = RefCell::new(Zeroizing::new(vec![0]));
}

// --- crypto ---------------------------------------------------------------------------

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::getrandom(&mut bytes).expect("no system random source");
    bytes
}

fn seal(key: &[u8; KEY_LEN], plain: &[u8], aad: &[u8]) -> Vec<u8> {
    let cipher = Aes256Gcm::new(key.into());
    let nonce: [u8; NONCE_LEN] = random();
    let sealed = cipher.encrypt(Nonce::from_slice(&nonce), Payload { msg: plain, aad }).expect("AES-GCM encrypts any input");
    let mut out = Vec::with_capacity(1 + NONCE_LEN + sealed.len());
    out.push(BLOB_VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    out
}

fn open(key: &[u8; KEY_LEN], blob: &[u8], aad: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if blob.len() < 1 + NONCE_LEN || blob[0] != BLOB_VERSION {
        return None;
    }
    let cipher = Aes256Gcm::new(key.into());
    let nonce = Nonce::from_slice(&blob[1..1 + NONCE_LEN]);
    cipher.decrypt(nonce, Payload { msg: &blob[1 + NONCE_LEN..], aad }).ok().map(Zeroizing::new)
}

fn derive(primary: &str, salt: &[u8], memory_kib: u32, passes: u32) -> Option<Key> {
    let params = Params::new(memory_kib, passes, 1, Some(KEY_LEN)).ok()?;
    let mut key: Key = Zeroizing::new([0u8; KEY_LEN]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(primary.as_bytes(), salt, key.as_mut()).ok()?;
    Some(key)
}

/// Associated data of a login field: binds it to its origin and its role.
fn field_aad(origin: &str, field: &str) -> Vec<u8> {
    format!("lumiweb login\0{origin}\0{field}").into_bytes()
}

// --- the store key ----------------------------------------------------------------------

struct Wrapped {
    salt: Vec<u8>,
    memory_kib: u32,
    passes: u32,
    blob: Vec<u8>,
    has_primary: bool,
}

fn wrapped(db: &Connection) -> rusqlite::Result<Option<Wrapped>> {
    db.query_row("SELECT salt, memory_kib, passes, wrapped, has_primary FROM login_key WHERE id = 1", [], |r| {
        Ok(Wrapped { salt: r.get(0)?, memory_kib: r.get(1)?, passes: r.get(2)?, blob: r.get(3)?, has_primary: r.get::<_, i64>(4)? != 0 })
    })
    .optional()
}

/// Wraps `key` with `primary` and stores it (replacing the previous wrapping).
fn store_wrapped(db: &Connection, key: &[u8; KEY_LEN], primary: &str) -> rusqlite::Result<bool> {
    let salt: [u8; SALT_LEN] = random();
    let Some(kek) = derive(primary, &salt, MEMORY_KIB, PASSES) else { return Ok(false) };
    let blob = seal(&kek, key, WRAP_AAD);
    db.execute(
        "INSERT INTO login_key (id, salt, memory_kib, passes, wrapped, has_primary) VALUES (1, ?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET salt = ?1, memory_kib = ?2, passes = ?3, wrapped = ?4, has_primary = ?5",
        params![salt.to_vec(), MEMORY_KIB, PASSES, blob, !primary.is_empty() as i64],
    )?;
    Ok(true)
}

fn unwrap_with(w: &Wrapped, primary: &str) -> Option<Key> {
    let kek = derive(primary, &w.salt, w.memory_kib, w.passes)?;
    let plain = open(&kek, &w.blob, WRAP_AAD)?;
    if plain.len() != KEY_LEN {
        return None;
    }
    let mut key: Key = Zeroizing::new([0u8; KEY_LEN]);
    key.copy_from_slice(&plain);
    Some(key)
}

/// The store key, unlocking (or creating) the store by itself when it has no
/// primary password. None while a primary password is needed.
fn store_key(db: &Connection) -> rusqlite::Result<Option<Key>> {
    if let Some(key) = STORE_KEY.with(|k| k.borrow().clone()) {
        return Ok(Some(key));
    }
    let key = match wrapped(db)? {
        Some(w) if w.has_primary => return Ok(None),
        Some(w) => unwrap_with(&w, ""),
        None => {
            let key: Key = Zeroizing::new(random());
            if !store_wrapped(db, &key, "")? {
                return Ok(None);
            }
            Some(key)
        }
    };
    STORE_KEY.with(|k| *k.borrow_mut() = key.clone());
    Ok(key)
}

// --- logins -------------------------------------------------------------------------------

/// "scheme://host[:port]" of an http(s) URL ("" for anything else); the host in
/// lower case, the scheme's default port left out (as `location.origin`).
pub fn origin_of(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return String::new() };
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return String::new();
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority).to_ascii_lowercase();
    let default_port = if scheme == "https" { ":443" } else { ":80" };
    let host_port = host_port.strip_suffix(default_port).unwrap_or(&host_port);
    if host_port.is_empty() {
        return String::new();
    }
    format!("{scheme}://{host_port}")
}

struct Login {
    id: i64,
    origin: String,
    user: Zeroizing<String>,
    password: Zeroizing<String>,
    created: i64,
    changed: i64,
    used: i64,
    uses: i64,
}

fn decrypt_row(key: &[u8; KEY_LEN], row: &rusqlite::Row) -> rusqlite::Result<Option<Login>> {
    let origin: String = row.get(1)?;
    let user_blob: Vec<u8> = row.get(2)?;
    let password_blob: Vec<u8> = row.get(3)?;
    let user = open(key, &user_blob, &field_aad(&origin, "user"));
    let password = open(key, &password_blob, &field_aad(&origin, "password"));
    let (Some(user), Some(password)) = (user, password) else { return Ok(None) };
    Ok(Some(Login {
        id: row.get(0)?,
        origin,
        user: Zeroizing::new(String::from_utf8_lossy(&user).into_owned()),
        password: Zeroizing::new(String::from_utf8_lossy(&password).into_owned()),
        created: row.get(4)?,
        changed: row.get(5)?,
        used: row.get(6)?,
        uses: row.get(7)?,
    }))
}

const LOGIN_COLUMNS: &str = "id, origin, user, password, created, changed, used, uses";

/// Logins of one origin ("" = all), newest use first. Records that do not decrypt
/// (damaged, or made with another store key) are skipped.
fn logins(db: &Connection, key: &[u8; KEY_LEN], origin: &str) -> rusqlite::Result<Vec<Login>> {
    let mut stmt = db.prepare(&format!(
        "SELECT {LOGIN_COLUMNS} FROM logins WHERE ?1 = '' OR origin = ?1 ORDER BY used DESC, changed DESC"
    ))?;
    let mut rows = stmt.query(params![origin])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        if let Some(login) = decrypt_row(key, row)? {
            out.push(login);
        }
    }
    Ok(out)
}

fn login(db: &Connection, key: &[u8; KEY_LEN], id: i64) -> rusqlite::Result<Option<Login>> {
    let mut stmt = db.prepare(&format!("SELECT {LOGIN_COLUMNS} FROM logins WHERE id = ?1"))?;
    let mut rows = stmt.query(params![id])?;
    match rows.next()? {
        Some(row) => decrypt_row(key, row),
        None => Ok(None),
    }
}

fn write_login(db: &Connection, key: &[u8; KEY_LEN], id: Option<i64>, origin: &str, user: &str, password: &str) -> rusqlite::Result<i64> {
    let user_blob = seal(key, user.as_bytes(), &field_aad(origin, "user"));
    let password_blob = seal(key, password.as_bytes(), &field_aad(origin, "password"));
    let t = now();
    match id {
        Some(id) => {
            db.execute(
                "UPDATE logins SET user = ?2, password = ?3, changed = ?4 WHERE id = ?1",
                params![id, user_blob, password_blob, t],
            )?;
            Ok(id)
        }
        None => {
            db.execute(
                "INSERT INTO logins (origin, user, password, created, changed, used, uses) VALUES (?1, ?2, ?3, ?4, ?4, ?4, 1)",
                params![origin, user_blob, password_blob, t],
            )?;
            Ok(db.last_insert_rowid())
        }
    }
}

fn hand_out(secret: &str) -> *const c_char {
    SECRET.with(|s| {
        let mut buffer = s.borrow_mut();
        buffer.zeroize();
        let mut bytes: Vec<u8> = secret.bytes().filter(|b| *b != 0).collect();
        bytes.push(0);
        **buffer = bytes;
        buffer.as_ptr() as *const c_char
    })
}

// --- C ABI ------------------------------------------------------------------------------

/// STATE_* bits: whether the store exists, has a primary password, is open now.
#[no_mangle]
pub extern "C" fn ldb_pw_state() -> u32 {
    let unlocked = STORE_KEY.with(|k| k.borrow().is_some());
    with_db(|db| {
        let w = wrapped(db)?;
        let mut state = if unlocked { STATE_UNLOCKED } else { 0 };
        if let Some(w) = w {
            state |= STATE_EXISTS;
            if w.has_primary {
                state |= STATE_PRIMARY;
            }
        }
        Ok(state)
    })
}

/// Opens the store with the primary password; 1 if it was right.
#[no_mangle]
pub unsafe extern "C" fn ldb_pw_unlock(primary: *const u8, len: usize) -> u32 {
    let primary = Zeroizing::new(text(primary, len).to_string());
    with_db(|db| {
        let Some(w) = wrapped(db)? else { return Ok(store_key(db)?.is_some() as u32) };
        let key = unwrap_with(&w, &primary);
        let ok = key.is_some();
        if ok {
            STORE_KEY.with(|k| *k.borrow_mut() = key);
        }
        Ok(ok as u32)
    })
}

/// Forgets the store key (and the last password handed out). With a primary
/// password the logins then need it again; without one the store reopens by itself.
#[no_mangle]
pub extern "C" fn ldb_pw_lock() {
    STORE_KEY.with(|k| *k.borrow_mut() = None);
    ldb_pw_forget();
}

/// Wipes the last password handed out by ldb_pw_password / ldb_pw_generate.
#[no_mangle]
pub extern "C" fn ldb_pw_forget() {
    SECRET.with(|s| {
        let mut buffer = s.borrow_mut();
        buffer.zeroize();
        **buffer = vec![0];
    });
}

/// Sets, changes or (new = "") removes the primary password. `old` must be the
/// current one ("" when there is none). Returns 1 on success.
#[no_mangle]
pub unsafe extern "C" fn ldb_pw_set_primary(old: *const u8, old_len: usize, new: *const u8, new_len: usize) -> u32 {
    let old = Zeroizing::new(text(old, old_len).to_string());
    let new = Zeroizing::new(text(new, new_len).to_string());
    with_db(|db| {
        let key = match wrapped(db)? {
            Some(w) => unwrap_with(&w, &old),
            None => store_key(db)?,
        };
        let Some(key) = key else { return Ok(0) };
        if !store_wrapped(db, &key, &new)? {
            return Ok(0);
        }
        STORE_KEY.with(|k| *k.borrow_mut() = Some(key));
        Ok(1)
    })
}

/// What saving this login would do: CHECK_NEW, CHECK_SAVED (already saved as is),
/// CHECK_CHANGED (this user is saved with another password), CHECK_LOCKED.
#[no_mangle]
pub unsafe extern "C" fn ldb_pw_check(url: *const u8, url_len: usize, user: *const u8, user_len: usize, password: *const u8, password_len: usize) -> u32 {
    let origin = origin_of(text(url, url_len));
    let (user, password) = (text(user, user_len), text(password, password_len));
    with_db(|db| {
        let Some(key) = store_key(db)? else { return Ok(CHECK_LOCKED) };
        for login in logins(db, &key, &origin)? {
            if login.user.as_str() == user {
                return Ok(if login.password.as_str() == password { CHECK_SAVED } else { CHECK_CHANGED });
            }
        }
        Ok(CHECK_NEW)
    })
}

/// Saves a login for the URL's origin; an existing one with the same user name gets
/// the new password. Returns its id (0 if the store is locked or the URL is not http(s)).
#[no_mangle]
pub unsafe extern "C" fn ldb_pw_save(url: *const u8, url_len: usize, user: *const u8, user_len: usize, password: *const u8, password_len: usize) -> i64 {
    let origin = origin_of(text(url, url_len));
    let (user, password) = (text(user, user_len), text(password, password_len));
    if origin.is_empty() || password.is_empty() {
        return 0;
    }
    with_db(|db| {
        let Some(key) = store_key(db)? else { return Ok(0) };
        let existing = logins(db, &key, &origin)?.into_iter().find(|l| l.user.as_str() == user).map(|l| l.id);
        write_login(db, &key, existing, &origin, user, password)
    })
}

/// Changes a saved login; 1 on success.
#[no_mangle]
pub unsafe extern "C" fn ldb_pw_update(id: i64, user: *const u8, user_len: usize, password: *const u8, password_len: usize) -> u32 {
    let (user, password) = (text(user, user_len), text(password, password_len));
    if password.is_empty() {
        return 0;
    }
    with_db(|db| {
        let Some(key) = store_key(db)? else { return Ok(0) };
        let Some(old) = login(db, &key, id)? else { return Ok(0) };
        write_login(db, &key, Some(id), &old.origin, user, password)?;
        Ok(1)
    })
}

#[no_mangle]
pub extern "C" fn ldb_pw_delete(id: i64) {
    with_db(|db| db.execute("DELETE FROM logins WHERE id = ?1", params![id]).map(|_| ()));
}

/// Notes that a login was filled into a page (orders the lists).
#[no_mangle]
pub extern "C" fn ldb_pw_used(id: i64) {
    with_db(|db| db.execute("UPDATE logins SET used = ?2, uses = uses + 1 WHERE id = ?1", params![id, now()]).map(|_| ()));
}

/// How many logins the URL's origin has (works while locked: origins are not secret).
#[no_mangle]
pub unsafe extern "C" fn ldb_pw_count(url: *const u8, url_len: usize) -> i64 {
    let origin = origin_of(text(url, url_len));
    if origin.is_empty() {
        return 0;
    }
    with_db(|db| db.query_row("SELECT COUNT(*) FROM logins WHERE origin = ?1", params![origin], |r| r.get(0)))
}

/// Logins of the URL's origin: rows of (id, user), newest use first. 0 if locked.
#[no_mangle]
pub unsafe extern "C" fn ldb_pw_for_site(url: *const u8, url_len: usize) -> u32 {
    let origin = origin_of(text(url, url_len));
    if origin.is_empty() {
        return 0;
    }
    let rows: Option<Vec<Vec<String>>> = with_db(|db| {
        let Some(key) = store_key(db)? else { return Ok(None) };
        Ok(Some(logins(db, &key, &origin)?.into_iter().map(|l| vec![l.id.to_string(), l.user.to_string()]).collect()))
    });
    rows.map_or(0, |rows| give_set(ResultSet::new(rows)))
}

/// Every login whose origin or user name contains `query` (any case): rows of
/// (id, origin, user, created, changed, used, uses), sorted by origin. 0 if locked.
/// Passwords are not in the list: ask for one with ldb_pw_password.
#[no_mangle]
pub unsafe extern "C" fn ldb_pw_list(query: *const u8, query_len: usize) -> u32 {
    let query = text(query, query_len).to_lowercase();
    // Result sets are handed out after with_db (both use the same core).
    let rows: Option<Vec<Vec<String>>> = with_db(|db| {
        let Some(key) = store_key(db)? else { return Ok(None) };
        let mut all = logins(db, &key, "")?;
        all.retain(|l| query.is_empty() || l.origin.contains(&query) || l.user.to_lowercase().contains(&query));
        all.sort_by(|a, b| a.origin.cmp(&b.origin).then_with(|| a.user.cmp(&b.user)));
        let rows = all
            .into_iter()
            .map(|l| {
                vec![
                    l.id.to_string(),
                    l.origin.clone(),
                    l.user.to_string(),
                    l.created.to_string(),
                    l.changed.to_string(),
                    l.used.to_string(),
                    l.uses.to_string(),
                ]
            })
            .collect();
        Ok(Some(rows))
    });
    rows.map_or(0, |rows| give_set(ResultSet::new(rows)))
}

/// The password of a login, valid until the next ldb_pw_password / ldb_pw_generate /
/// ldb_pw_forget / ldb_pw_lock ("" if locked or unknown).
#[no_mangle]
pub extern "C" fn ldb_pw_password(id: i64) -> *const c_char {
    let password: Zeroizing<String> = with_db(|db| {
        let Some(key) = store_key(db)? else { return Ok(Zeroizing::default()) };
        Ok(login(db, &key, id)?.map(|l| l.password).unwrap_or_default())
    });
    hand_out(&password)
}

/// A new random password of `len` characters (8..=64): letters, digits and a few
/// symbols, without look-alikes (0 O, 1 l I), at least one of each kind. Valid as
/// ldb_pw_password's result.
#[no_mangle]
pub extern "C" fn ldb_pw_generate(len: u32) -> *const c_char {
    hand_out(&generate(len.clamp(8, 64) as usize))
}

fn generate(len: usize) -> Zeroizing<String> {
    const SETS: [&[u8]; 4] = [b"abcdefghijkmnopqrstuvwxyz", b"ABCDEFGHJKLMNPQRSTUVWXYZ", b"23456789", b"-_.!?#%+="];
    loop {
        let mut out = Zeroizing::new(String::with_capacity(len));
        let mut kinds = [false; 4];
        for _ in 0..len {
            // Mostly letters and digits; symbols one time in eight.
            let pick: [u8; 2] = random();
            let set = match pick[0] % 16 { 0..=5 => 0, 6..=10 => 1, 11..=13 => 2, _ => 3 };
            kinds[set] = true;
            let chars = SETS[set];
            out.push(chars[(u16::from_le_bytes(pick) as usize >> 4) % chars.len()] as char);
        }
        if kinds.iter().all(|k| *k) {
            return out;
        }
    }
}

/// Forgot the primary password: deletes every saved login and the store key, as
/// Firefox's "reset primary password" does. The next save starts a new store.
#[no_mangle]
pub extern "C" fn ldb_pw_reset() {
    ldb_pw_lock();
    with_db(|db| db.execute_batch("DELETE FROM logins; DELETE FROM login_key;"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins() {
        assert_eq!(origin_of("https://Example.com/login?x"), "https://example.com");
        assert_eq!(origin_of("https://a.b:443/"), "https://a.b");
        assert_eq!(origin_of("http://a.b:8080/x"), "http://a.b:8080");
        assert_eq!(origin_of("https://u:p@a.b/"), "https://a.b");
        assert_eq!(origin_of("lumi://hasla"), "");
    }

    #[test]
    fn sealed_fields_are_bound_to_origin() {
        let key: [u8; KEY_LEN] = random();
        let blob = seal(&key, b"secret", &field_aad("https://a.b", "password"));
        assert_eq!(open(&key, &blob, &field_aad("https://a.b", "password")).unwrap().as_slice(), b"secret");
        assert!(open(&key, &blob, &field_aad("https://evil.test", "password")).is_none());
        assert!(open(&key, &blob, &field_aad("https://a.b", "user")).is_none());
    }

    #[test]
    fn generated_passwords() {
        let p = generate(20);
        assert_eq!(p.len(), 20);
        assert!(p.chars().any(|c| c.is_ascii_digit()) && p.chars().any(|c| c.is_ascii_uppercase()));
        assert!(!p.contains(['0', 'O', '1', 'l', 'I']));
    }
}
