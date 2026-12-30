use super::jobs::{Admission, Attempt};
use super::policy::{AuthMode, AuthPolicy};
use super::records::AccountRole;
use super::store::AccountStore;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

struct World(PathBuf);
impl World {
    fn new() -> io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "barricade-auth-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}
impl Drop for World {
    fn drop(&mut self) {
        for name in [
            "accounts.barricadedb",
            "accounts.barricadedb.tmp",
            "accounts.barricadedb.lock",
            "accounts.barricadedb.service.lock",
        ] {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn proof(
    store: &AccountStore,
    policy: &AuthPolicy,
    name: &str,
    password: &str,
) -> Result<Admission, &'static str> {
    Ok(match store.prepare(policy, name, password.to_owned())? {
        Attempt::Ready(ready) => ready,
        Attempt::Verify(work) => work.run(),
    })
}

#[test]
fn disk_enrollment_ban_whitelist_and_inflight_changes() -> Result<(), Box<dyn std::error::Error>> {
    let world = World::new()?;
    let mut store = AccountStore::open(&world.0)?;
    let policy = AuthPolicy::new(AuthMode::AutoCreate, false, None)?;
    let whitelist = AuthPolicy::new(AuthMode::Whitelist, false, None)?;
    let secret = "not-real-fixture-credential-2085";
    let p = proof(&store, &policy, "Alice", secret)?;
    assert_eq!(
        store.complete(&policy, "Alice", p),
        Ok((AccountRole::User, true))
    );
    let data = fs::read(world.0.join("accounts.barricadedb"))?;
    assert!(
        !data
            .windows(secret.len())
            .any(|window| window == secret.as_bytes())
    );
    let mut store = AccountStore::open(&world.0)?;
    assert_eq!(store.role("aLiCe"), Some(AccountRole::User));
    let wrong = proof(&store, &policy, "ALICE", "wrong")?;
    assert_eq!(
        store.complete(&policy, "ALICE", wrong),
        Err("InvalidUsernamePassword")
    );
    let unlisted = proof(&store, &whitelist, "ALICE", secret)?;
    assert_eq!(
        store.complete(&whitelist, "ALICE", unlisted),
        Err("AccessDenied")
    );
    store.set_whitelisted("alice", true)?;
    store.set_role("ALICE", AccountRole::Moderator)?;
    let good = proof(&store, &whitelist, "alice", secret)?;
    assert_eq!(
        store.complete(&whitelist, "alice", good),
        Ok((AccountRole::Moderator, true))
    );
    let pending = proof(&store, &policy, "Alice", secret)?;
    store.bind_steam_id("Alice", 76_561_198_000_000_010)?;
    store.set_banned("alice", true, Some("moderated"))?;
    assert_eq!(store.complete(&policy, "Alice", pending), Err("Banned"));
    let store = AccountStore::open(&world.0)?;
    assert!(store.is_steam_banned(76_561_198_000_000_010));
    let mut corrupted = fs::read(world.0.join("accounts.barricadedb"))?;
    if let Some(last) = corrupted.last_mut() {
        *last ^= 1;
    }
    fs::write(world.0.join("accounts.barricadedb"), corrupted)?;
    assert!(AccountStore::open(&world.0).is_err());
    Ok(())
}

#[test]
fn open_guest_cannot_claim_enrollment_or_evade_ban_on_case_change()
-> Result<(), Box<dyn std::error::Error>> {
    let world = World::new()?;
    let mut store = AccountStore::open(&world.0)?;
    let policy = AuthPolicy::new(AuthMode::Open, true, None)?;
    let original = proof(&store, &policy, "Guest", "")?;
    let waiting = proof(&store, &policy, "Guest", "")?;
    assert_eq!(
        store.complete(&policy, "Guest", original),
        Ok((AccountRole::User, false))
    );
    store.set_banned("Guest", true, None)?;
    assert!(store.set_role("guest", AccountRole::Admin).is_err());
    assert_eq!(
        store.complete(&policy, "Guest", waiting),
        Err("AccessDenied")
    );
    let blocked = proof(&store, &policy, "GUEST", "")?;
    assert_eq!(store.complete(&policy, "GUEST", blocked), Err("Banned"));
    store.set_banned("Guest", false, None)?;
    store.create_account("Guest", "offline-enrollment")?;
    let wrong = proof(&store, &policy, "gUeSt", "")?;
    assert_eq!(
        store.complete(&policy, "gUeSt", wrong),
        Err("InvalidUsernamePassword")
    );
    Ok(())
}

#[test]
fn offline_lock_is_released_with_the_handle() -> std::io::Result<()> {
    let world = World::new()?;
    let owner = AccountStore::lock_server(&world.0)?;
    assert!(
        matches!(AccountStore::lock_server(&world.0), Err(e) if e.kind()==std::io::ErrorKind::WouldBlock)
    );
    drop(owner);
    let _next_owner = AccountStore::lock_server(&world.0)?;
    Ok(())
}

#[test]
fn checksum_never_learns_missing_or_invalid_pins() -> Result<(), Box<dyn std::error::Error>> {
    let a = "a".repeat(32);
    let b = "b".repeat(32);
    let c = "c".repeat(32);
    assert!(AuthPolicy::new(AuthMode::Open, false, Some([None, Some(&b), Some(&c)])).is_err());
    assert!(AuthPolicy::new(AuthMode::Open, false, Some([Some(&a), Some("x"), Some(&c)])).is_err());
    let policy = AuthPolicy::new(AuthMode::Open, false, Some([Some(&a), Some(&b), Some(&c)]))?;
    assert!(policy.matches_totals(&a, &b, &c));
    assert!(!policy.matches_totals(&a, &b, &a));
    Ok(())
}
