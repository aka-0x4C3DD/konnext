#![allow(clippy::similar_names)]

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use konnext_core::drive::{
    Causality, DriveError, DriveManager, SyncAction, VersionVector, conflict_name, decide,
};
use konnext_core::drive_sync::{
    MountRegistry, SharedDrive, SyncReport, authorize, filter_peer_folders, spawn_inbox_pump,
    sync_with_peer,
};
use konnext_net::quic::{KonnextEndpoint, LocalDeviceMeta, QuicPeerSession};
use konnext_platform::trash_ops;
use konnext_proto::drive::{
    DriveFileRecord, DriveFolderMeta, DriveRequestFile, DriveSyncManifest,
    MAX_DRIVE_MANIFEST_RECORDS, MAX_SHARED_FOLDERS, MountEndpointInfo, MountOffer, MountProtocol,
};
use konnext_proto::identity::{CertFingerprint, DeviceIdentity};
use konnext_proto::message::{Envelope, PeerOs};
use konnext_proto::transport::PeerTransport;
use konnext_proto::{Capability, CapabilitySet};
use tokio::sync::mpsc;
use uuid::Uuid;

fn vv(entries: &[(&str, u64)]) -> VersionVector {
    VersionVector::from_map(
        &entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), *v))
            .collect::<BTreeMap<_, _>>(),
    )
}

fn record(
    path: &str,
    vv_entries: &[(&str, u64)],
    content: &[u8],
    deleted: bool,
) -> DriveFileRecord {
    DriveFileRecord {
        relative_path: path.to_string(),
        size: if deleted { 0 } else { content.len() as u64 },
        modified_ms: 1_000,
        blake3_hash: if deleted {
            [0; 32]
        } else {
            *blake3::hash(content).as_bytes()
        },
        version_vector: vv(vv_entries).into_map(),
        deleted,
        origin_device_name: "Dev".to_string(),
    }
}

#[test]
fn version_vectors_compare_causally_and_merge() {
    let base = vv(&[("a", 1)]);
    assert_eq!(base.compare(&base.clone()), Causality::Equal);
    assert_eq!(vv(&[("a", 2)]).compare(&base), Causality::Dominates);
    assert_eq!(
        base.compare(&vv(&[("a", 1), ("b", 1)])),
        Causality::Dominated
    );
    assert_eq!(
        vv(&[("a", 2)]).compare(&vv(&[("a", 1), ("b", 1)])),
        Causality::Concurrent
    );
    assert_eq!(
        VersionVector::default().compare(&VersionVector::default()),
        Causality::Equal
    );
    let mut merged = vv(&[("a", 2)]);
    merged.merge(&vv(&[("a", 1), ("b", 3)]));
    assert_eq!(
        (merged.get("a"), merged.get("b"), merged.get("c")),
        (2, 3, 0)
    );
    merged.bump("c");
    assert_eq!(merged.get("c"), 1);
}

#[test]
fn conflict_copy_name_is_deterministic_and_safe() {
    // 2026-12-03 13:05:00 UTC
    let ms = 1_796_303_100_000;
    assert_eq!(
        conflict_name("docs/report.txt", "Alice's Laptop", ms, 1),
        "docs/report (conflict from Alice_s Laptop 2026-12-03 1305).txt"
    );
    assert_eq!(
        conflict_name("Makefile", "Bob", ms, 1),
        "Makefile (conflict from Bob 2026-12-03 1305)"
    );
    assert_eq!(
        conflict_name(".bashrc", "Bob", ms, 2),
        ".bashrc (conflict from Bob 2026-12-03 1305 #2)"
    );
    assert_eq!(
        conflict_name("a.tar.gz", "x/../y:z", ms, 1),
        "a.tar (conflict from x____y_z 2026-12-03 1305).gz"
    );
    assert_eq!(
        conflict_name("a.txt", "Bob", ms, 1),
        conflict_name("a.txt", "Bob", ms, 1)
    );
}

#[test]
fn deletion_never_beats_an_edit_in_the_planner() {
    let base = record("f.txt", &[("a", 1)], b"v1", false);
    let edited = record("f.txt", &[("a", 2)], b"v2", false);
    let deleted_concurrently = record("f.txt", &[("a", 1), ("b", 1)], b"", true);
    let deleted_after_edit = record("f.txt", &[("a", 2), ("b", 1)], b"", true);

    // Concurrent delete vs edit: the edit survives and resurrects.
    assert!(matches!(
        decide(Some(&edited), &deleted_concurrently),
        Some(SyncAction::Resurrect(_))
    ));
    // Local tombstone vs concurrent remote edit: download the edit.
    assert!(matches!(
        decide(Some(&deleted_concurrently), &edited),
        Some(SyncAction::Download(_))
    ));
    // Only a strictly dominating delete of an unmodified file trashes it.
    assert!(matches!(
        decide(Some(&edited), &deleted_after_edit),
        Some(SyncAction::TrashLocal(_))
    ));
    assert!(matches!(
        decide(Some(&base), &deleted_concurrently),
        Some(SyncAction::TrashLocal(_))
    ));
    // Local dominating or equal: nothing to do.
    assert_eq!(decide(Some(&edited), &base), None);
    assert_eq!(decide(Some(&base), &base), None);
    // New remote file / unknown remote tombstone.
    assert!(matches!(decide(None, &base), Some(SyncAction::Download(_))));
    assert!(matches!(
        decide(None, &deleted_concurrently),
        Some(SyncAction::AdoptVersion(_))
    ));
    // Same content concurrently: merge versions only.
    let twin = record("f.txt", &[("b", 1)], b"v2", false);
    assert!(matches!(
        decide(Some(&edited), &twin),
        Some(SyncAction::AdoptVersion(_))
    ));
}

#[test]
fn concurrent_edits_pick_the_same_winner_on_both_sides() {
    let mut a = record("f.txt", &[("a", 1)], b"alice", false);
    let mut b = record("f.txt", &[("b", 1)], b"bobby", false);
    a.modified_ms = 5_000;
    b.modified_ms = 9_000;
    a.origin_device_name = "Alice".into();
    b.origin_device_name = "Bob".into();
    // Bob is newer: Alice (the loser) keeps a conflict copy, Bob keeps his file.
    match decide(Some(&a), &b) {
        Some(SyncAction::ConflictThenDownload { conflict_path, .. }) => {
            assert!(conflict_path.starts_with("f (conflict from Alice 1970-01-01 0000"));
        }
        other => panic!("alice must lose, got {other:?}"),
    }
    assert_eq!(decide(Some(&b), &a), None);
}

fn manager(dir: &Path) -> DriveManager {
    DriveManager::load_or_init(&dir.join("state"), "dev-1", "Alice").unwrap()
}

#[test]
fn folder_limit_overlap_and_persistence() {
    let tmp = tempfile::tempdir().unwrap();
    let mut mgr = manager(tmp.path());
    let mut metas = Vec::new();
    for i in 0..MAX_SHARED_FOLDERS {
        let dir = tmp.path().join(format!("f{i}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("x.txt"), format!("file {i}")).unwrap();
        metas.push(
            mgr.add_folder(&dir, &format!("Folder {i}"), i % 2 == 0)
                .unwrap(),
        );
    }
    let extra = tmp.path().join("extra");
    fs::create_dir_all(&extra).unwrap();
    assert!(matches!(
        mgr.add_folder(&extra, "11th", false),
        Err(DriveError::TooManyFolders)
    ));
    mgr.remove_folder(metas[9].folder_id).unwrap();
    assert!(mgr.folder(metas[9].folder_id).is_err());
    // Re-adding the same directory twice, or a parent/child of a shared dir, is refused.
    assert!(matches!(
        mgr.add_folder(&tmp.path().join("f0"), "dup", false),
        Err(DriveError::Overlap(_))
    ));
    fs::create_dir_all(tmp.path().join("f1/inner")).unwrap();
    assert!(matches!(
        mgr.add_folder(&tmp.path().join("f1/inner"), "child", false),
        Err(DriveError::Overlap(_))
    ));
    // Removing a folder never deletes user files.
    assert!(tmp.path().join("f9/x.txt").is_file());

    let reloaded = manager(tmp.path());
    assert_eq!(reloaded.metas(), mgr.metas());
    let first = reloaded.folder(metas[0].folder_id).unwrap();
    assert_eq!(
        first.record("x.txt").unwrap().blake3_hash,
        *blake3::hash(b"file 0").as_bytes()
    );
    assert!(first.meta().read_only);
}

#[test]
fn rescan_tracks_new_edited_deleted_and_skips_unsyncable_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("share");
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/a.txt"), b"one").unwrap();
    fs::write(dir.join("half.bin.konnext.part"), b"partial").unwrap();
    #[cfg(unix)]
    {
        fs::write(dir.join("stream:evil"), b"x").unwrap();
        std::os::unix::fs::symlink("/etc/hostname", dir.join("link")).unwrap();
    }

    let mut mgr = manager(tmp.path());
    let meta = mgr.add_folder(&dir, "Share", false).unwrap();
    let folder = mgr.folder_mut(meta.folder_id).unwrap();
    let a = folder.record("sub/a.txt").unwrap().clone();
    assert_eq!(a.version_vector.get("dev-1"), Some(&1));
    assert_eq!(a.origin_device_name, "Alice");
    assert!(folder.record("half.bin.konnext.part").is_none());
    assert!(folder.record("stream:evil").is_none());
    assert!(folder.record("link").is_none());

    let report = folder.rescan(10).unwrap();
    assert_eq!(report.changed, 0, "unchanged files keep their version");
    assert!(report.skipped.iter().any(|s| s == "half.bin.konnext.part"));
    #[cfg(unix)]
    assert!(report.skipped.iter().any(|s| s == "stream:evil"));

    // Same-byte-length edit in the same millisecond still bumps version via BLAKE3.
    fs::write(dir.join("sub/a.txt"), b"two").unwrap();
    folder.rescan(20).unwrap();
    let edited = folder.record("sub/a.txt").unwrap();
    assert_eq!(edited.version_vector.get("dev-1"), Some(&2));
    assert_eq!(edited.size, 3);

    trash_ops::move_to_trash(&dir.join("sub/a.txt")).unwrap();
    folder.rescan(30).unwrap();
    let gone = folder.record("sub/a.txt").unwrap();
    assert!(gone.deleted && gone.version_vector.get("dev-1") == Some(&3));

    fs::write(dir.join("sub/a.txt"), b"back").unwrap();
    folder.rescan(40).unwrap();
    let back = folder.record("sub/a.txt").unwrap();
    assert!(!back.deleted && back.version_vector.get("dev-1") == Some(&4));

    let parts = folder.manifest_parts();
    assert!(parts.last().unwrap().last);
    assert!(parts.iter().all(|p| p.validate().is_ok()));
}

#[test]
fn requests_and_local_trash_protect_sandbox_and_modified_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("share");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("ok.txt"), b"ok").unwrap();
    fs::write(tmp.path().join("secret.txt"), b"secret").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(tmp.path().join("secret.txt"), dir.join("peek.txt")).unwrap();

    let mut mgr = manager(tmp.path());
    let meta = mgr.add_folder(&dir, "Share", false).unwrap();
    let folder = mgr.folder_mut(meta.folder_id).unwrap();
    assert!(folder.file_for_request("ok.txt").is_ok());
    for bad in [
        "../secret.txt",
        "/etc/passwd",
        "ok.txt:stream",
        "C:foo",
        "peek.txt",
        "missing.txt",
    ] {
        assert!(
            folder.file_for_request(bad).is_err(),
            "{bad} must be refused"
        );
    }
    // Same-size edit after scan: neither served nor trashed by a remote delete!
    fs::write(dir.join("ok.txt"), b"NO").unwrap();
    assert!(matches!(
        folder.file_for_request("ok.txt"),
        Err(DriveError::NotAvailable(_))
    ));
    let remote_del = record("ok.txt", &[("dev-1", 1), ("peer", 1)], b"", true);
    assert!(matches!(
        folder.trash_local(&remote_del),
        Err(DriveError::LocallyModified(_))
    ));
    assert_eq!(fs::read(dir.join("ok.txt")).unwrap(), b"NO");
}

#[test]
fn drive_dispatch_enforces_paired_peer_files_cap_and_shared_folders() {
    let peer = CertFingerprint::from_der(b"paired-peer");
    let stranger = CertFingerprint::from_der(b"stranger-peer");
    let paired: HashSet<CertFingerprint> = [peer].into_iter().collect();

    let folder_id = Uuid::new_v4();
    let request = Envelope::DriveRequest(DriveRequestFile {
        folder_id,
        relative_path: "a.txt".into(),
        transfer_id: Uuid::new_v4(),
    });
    let manifest = Envelope::DriveManifest(DriveSyncManifest {
        folder_id,
        part: 0,
        last: true,
        records: vec![],
    });
    let revoke = Envelope::MountRevoke {
        offer_id: Uuid::new_v4(),
    };
    let none = CapabilitySet::empty();
    for env in [&request, &manifest, &revoke] {
        assert!(matches!(
            authorize(env, &paired, &peer, none),
            Err(DriveError::Access(_))
        ));
        assert!(authorize(env, &paired, &peer, CapabilitySet::default_desk()).is_ok());
        assert!(matches!(
            authorize(env, &paired, &stranger, CapabilitySet::default_desk()),
            Err(DriveError::Unsolicited(_))
        ));
    }
    let mut kvm_only = CapabilitySet::empty();
    kvm_only.grant(Capability::Kvm);
    assert!(authorize(&request, &paired, &peer, kvm_only).is_err());

    // Unpaired peer rejected even on non-host-request DriveFolders; unshared folders stripped.
    assert!(matches!(
        authorize(
            &Envelope::DriveFolders(vec![]),
            &paired,
            &stranger,
            CapabilitySet::default_desk()
        ),
        Err(DriveError::Unsolicited(_))
    ));
    let mine = vec![DriveFolderMeta {
        folder_id,
        name: "Mine".into(),
        read_only: false,
    }];
    let theirs = vec![
        mine[0].clone(),
        DriveFolderMeta {
            folder_id: Uuid::new_v4(),
            name: "Unsolicited".into(),
            read_only: false,
        },
    ];
    assert!(filter_peer_folders(&mine, &paired, &stranger, theirs.clone()).is_err());
    let filtered = filter_peer_folders(&mine, &paired, &peer, theirs).unwrap();
    assert_eq!(filtered, mine);
}

#[test]
fn mount_offers_are_accepted_only_when_requested_once_and_from_paired_peer() {
    let peer = CertFingerprint::from_der(b"peer-a");
    let other_paired = CertFingerprint::from_der(b"peer-b");
    let stranger = CertFingerprint::from_der(b"stranger");
    let paired: HashSet<CertFingerprint> = [peer, other_paired].into_iter().collect();
    let offer = MountOffer {
        offer_id: Uuid::new_v4(),
        endpoint: MountEndpointInfo {
            protocol: MountProtocol::WebDav,
            port: 8443,
            auth_token_hash: [7; 32],
            share_name: "Docs".into(),
            read_only: true,
        },
    };
    let now = Instant::now();
    let mut reg = MountRegistry::default();
    assert!(reg.expect_offer_from(&paired, stranger, now).is_err());
    assert!(matches!(
        reg.accept_offer(&paired, &peer, offer.clone(), now),
        Err(DriveError::Unsolicited(_))
    ));
    reg.expect_offer_from(&paired, peer, now).unwrap();
    assert!(
        reg.accept_offer(&paired, &other_paired, offer.clone(), now)
            .is_err()
    );
    assert!(
        reg.accept_offer(&paired, &stranger, offer.clone(), now)
            .is_err()
    );
    assert_eq!(
        reg.accept_offer(&paired, &peer, offer.clone(), now)
            .unwrap(),
        offer.endpoint
    );
    assert!(
        reg.accept_offer(&paired, &peer, offer.clone(), now)
            .is_err(),
        "no replay"
    );
    assert!(reg.revoke(&other_paired, offer.offer_id).is_err());
    assert_eq!(reg.revoke(&peer, offer.offer_id).unwrap(), offer.endpoint);
    assert_eq!(reg.active_offers(), 0);

    reg.expect_offer_from(&paired, peer, now).unwrap();
    let later = now + Duration::from_secs(3600);
    assert!(matches!(
        reg.accept_offer(&paired, &peer, offer, later),
        Err(DriveError::Unsolicited(_))
    ));
}

struct Rig {
    _tmp: tempfile::TempDir,
    alice: SharedDrive,
    bob: SharedDrive,
    a_sess: Arc<QuicPeerSession>,
    b_sess: Arc<QuicPeerSession>,
    a_paired: HashSet<CertFingerprint>,
    b_paired: HashSet<CertFingerprint>,
    a_in: mpsc::Receiver<Envelope>,
    b_in: mpsc::Receiver<Envelope>,
    folder_id: Uuid,
    a_dir: PathBuf,
    b_dir: PathBuf,
}

fn endpoint(
    name: &str,
) -> (
    Arc<DeviceIdentity>,
    Arc<RwLock<HashSet<CertFingerprint>>>,
    KonnextEndpoint,
) {
    let id = Arc::new(DeviceIdentity::generate(name).unwrap());
    let pins = Arc::new(RwLock::new(HashSet::new()));
    let ep = KonnextEndpoint::bind(
        Arc::clone(&id),
        "127.0.0.1:0".parse().unwrap(),
        Arc::clone(&pins),
        LocalDeviceMeta {
            device_name: name.to_string(),
            os: PeerOs::Linux,
        },
        false,
    )
    .unwrap();
    (id, pins, ep)
}

async fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let (a_id, a_pins, a_ep) = endpoint("Alice");
    let (b_id, b_pins, b_ep) = endpoint("Bob");
    a_pins.write().unwrap().insert(b_id.fingerprint());
    b_pins.write().unwrap().insert(a_id.fingerprint());
    let b_addr = b_ep.local_addr().unwrap();
    let accept = tokio::spawn({
        let ep = b_ep.clone();
        async move { ep.accept_pinned_session().await }
    });
    let a_sess = Arc::new(a_ep.connect_pinned(b_addr).await.unwrap());
    let b_sess = Arc::new(accept.await.unwrap().unwrap());
    let (a_in, _) = spawn_inbox_pump(Arc::clone(&a_sess));
    let (b_in, _) = spawn_inbox_pump(Arc::clone(&b_sess));

    let a_dir = tmp.path().join("alice-docs");
    let b_dir = tmp.path().join("bob-docs");
    fs::create_dir_all(&a_dir).unwrap();
    fs::create_dir_all(&b_dir).unwrap();
    let alice: SharedDrive = Arc::new(Mutex::new(
        DriveManager::load_or_init(&tmp.path().join("a-state"), &a_id.device_id(), "Alice")
            .unwrap(),
    ));
    let bob: SharedDrive = Arc::new(Mutex::new(
        DriveManager::load_or_init(&tmp.path().join("b-state"), &b_id.device_id(), "Bob").unwrap(),
    ));
    Rig {
        a_paired: [b_id.fingerprint()].into_iter().collect(),
        b_paired: [a_id.fingerprint()].into_iter().collect(),
        a_dir,
        b_dir,
        folder_id: Uuid::nil(),
        _tmp: tmp,
        alice,
        bob,
        a_sess,
        b_sess,
        a_in,
        b_in,
    }
}

impl Rig {
    fn share(&mut self) {
        let meta = self
            .alice
            .lock()
            .unwrap()
            .add_folder(&self.a_dir, "Docs", false)
            .unwrap();
        self.bob
            .lock()
            .unwrap()
            .mirror_folder(&meta, &self.b_dir)
            .unwrap();
        self.folder_id = meta.folder_id;
    }

    async fn sync(&mut self) -> (SyncReport, SyncReport) {
        let files = CapabilitySet::default_desk();
        let (a, b) = tokio::join!(
            sync_with_peer(
                &self.alice,
                &self.a_sess,
                &mut self.a_in,
                &self.a_paired,
                files
            ),
            sync_with_peer(
                &self.bob,
                &self.b_sess,
                &mut self.b_in,
                &self.b_paired,
                files
            ),
        );
        (a.unwrap(), b.unwrap())
    }
}

fn payload(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from((i * 31) % 251).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_sync_exchanges_new_and_updated_files_with_blake3_verification() {
    let mut rig = rig().await;
    let big = payload(3 * 1024 * 1024);
    fs::create_dir_all(rig.a_dir.join("deep/er")).unwrap();
    fs::write(rig.a_dir.join("deep/er/big.bin"), &big).unwrap();
    fs::write(rig.a_dir.join("empty.txt"), b"").unwrap();
    fs::write(rig.b_dir.join("from-bob.txt"), b"hello from bob").unwrap();
    rig.share();
    let (a, b) = rig.sync().await;
    assert_eq!(fs::read(rig.b_dir.join("deep/er/big.bin")).unwrap(), big);
    assert_eq!(fs::read(rig.b_dir.join("empty.txt")).unwrap(), b"");
    assert_eq!(
        fs::read(rig.a_dir.join("from-bob.txt")).unwrap(),
        b"hello from bob"
    );
    assert_eq!((a.downloaded, b.downloaded), (1, 2));
    assert_eq!((a.served, b.served), (2, 1));
    assert!(!rig.b_dir.join("deep/er/big.bin.konnext.part").exists());

    // Dominating edit on Bob updates Alice's unmodified copy cleanly.
    fs::write(rig.b_dir.join("from-bob.txt"), b"updated by bob").unwrap();
    let (a2, b2) = rig.sync().await;
    assert_eq!((a2.downloaded, b2.downloaded), (1, 0));
    assert_eq!(
        fs::read(rig.a_dir.join("from-bob.txt")).unwrap(),
        b"updated by bob"
    );

    let (a3, b3) = rig.sync().await;
    assert_eq!(
        (a3.downloaded, b3.downloaded, a3.conflicts, b3.conflicts),
        (0, 0, 0, 0),
        "steady-state sync is a no-op"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_sync_streams_multipart_manifests_above_chunk_cap() {
    let mut rig = rig().await;
    let count = MAX_DRIVE_MANIFEST_RECORDS + 8;
    for idx in 0..count {
        fs::write(
            rig.a_dir.join(format!("item-{idx:03}.txt")),
            format!("payload-{idx}"),
        )
        .unwrap();
    }
    rig.share();
    let parts = rig
        .alice
        .lock()
        .unwrap()
        .folder(rig.folder_id)
        .unwrap()
        .manifest_parts();
    assert_eq!(parts.len(), 2);
    assert!(!parts[0].last && parts[1].last);

    let (_a, b) = rig.sync().await;
    assert_eq!(b.downloaded, count);
    assert_eq!(
        fs::read_to_string(rig.b_dir.join("item-070.txt")).unwrap(),
        "payload-70"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_remote_delete_of_an_unmodified_file_goes_to_the_os_trash() {
    let mut rig = rig().await;
    fs::write(rig.a_dir.join("old.txt"), b"keep me in trash").unwrap();
    rig.share();
    rig.sync().await;
    assert!(rig.b_dir.join("old.txt").is_file());

    let canonical_a = fs::canonicalize(&rig.a_dir).unwrap().join("old.txt");
    let canonical_b = fs::canonicalize(&rig.b_dir).unwrap().join("old.txt");

    // Simulate the user trashing the file on Bob, then syncing.
    trash_ops::move_to_trash(&rig.b_dir.join("old.txt")).unwrap();
    let (a, _b) = rig.sync().await;
    assert_eq!(a.trashed, 1);
    assert!(!rig.a_dir.join("old.txt").exists());

    #[cfg(target_os = "linux")]
    {
        let items = trash::os_limited::list().unwrap();
        let matching: Vec<_> = items
            .into_iter()
            .filter(|i| i.original_path() == canonical_a || i.original_path() == canonical_b)
            .collect();
        assert!(
            matching.iter().any(|i| i.original_path() == canonical_a),
            "deleted file on Alice must be recoverable from the OS Trash"
        );
        let _ = trash::os_limited::purge_all(matching);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (canonical_a, canonical_b);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_concurrent_edit_beats_delete_and_resurrects_the_file() {
    let mut rig = rig().await;
    fs::write(rig.a_dir.join("doc.txt"), b"version one").unwrap();
    rig.share();
    rig.sync().await;

    let canonical_b = fs::canonicalize(&rig.b_dir).unwrap().join("doc.txt");
    fs::write(rig.a_dir.join("doc.txt"), b"version two, edited on alice").unwrap();
    trash_ops::move_to_trash(&rig.b_dir.join("doc.txt")).unwrap();
    let (a, b) = rig.sync().await;
    assert_eq!(
        (a.trashed, b.trashed),
        (0, 0),
        "a delete must never beat an edit"
    );
    assert_eq!(a.resurrected, 1);
    let edited = b"version two, edited on alice";
    assert_eq!(fs::read(rig.a_dir.join("doc.txt")).unwrap(), edited);
    assert_eq!(fs::read(rig.b_dir.join("doc.txt")).unwrap(), edited);
    for _ in 0..2 {
        rig.sync().await;
    }
    let (a, b) = rig.sync().await;
    assert_eq!(
        a.downloaded + b.downloaded + a.adopted + b.adopted,
        0,
        "converged"
    );

    #[cfg(target_os = "linux")]
    if let Ok(items) = trash::os_limited::list() {
        let cleanup: Vec<_> = items
            .into_iter()
            .filter(|i| i.original_path() == canonical_b)
            .collect();
        let _ = trash::os_limited::purge_all(cleanup);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = canonical_b;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_concurrent_edits_create_one_identical_conflict_copy_on_both_devices() {
    let mut rig = rig().await;
    fs::write(rig.a_dir.join("plan.md"), b"base").unwrap();
    rig.share();
    rig.sync().await;

    fs::write(rig.a_dir.join("plan.md"), b"alice rewrote the plan").unwrap();
    fs::write(rig.b_dir.join("plan.md"), b"bob rewrote it differently!").unwrap();
    let (a, b) = rig.sync().await;
    assert_eq!(
        a.conflicts + b.conflicts,
        1,
        "exactly one side loses the tie-break"
    );
    rig.sync().await;
    let (a3, b3) = rig.sync().await;
    assert_eq!(
        (a3.downloaded, b3.downloaded, a3.conflicts, b3.conflicts),
        (0, 0, 0, 0)
    );

    let list = |dir: &Path| {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let (an, bn) = (list(&rig.a_dir), list(&rig.b_dir));
    assert_eq!(an, bn, "both devices end with the same files");
    assert_eq!(an.len(), 2, "original + one conflict copy: {an:?}");
    let copy = an.iter().find(|n| n.contains("(conflict from ")).unwrap();
    assert!(
        copy.starts_with("plan (conflict from ") && copy.ends_with(").md"),
        "{copy}"
    );
    for name in &an {
        assert_eq!(
            fs::read(rig.a_dir.join(name)).unwrap(),
            fs::read(rig.b_dir.join(name)).unwrap(),
            "{name} identical on both"
        );
    }
    let contents: HashSet<Vec<u8>> = an
        .iter()
        .map(|n| fs::read(rig.a_dir.join(n)).unwrap())
        .collect();
    assert!(contents.contains(b"alice rewrote the plan".as_slice()));
    assert!(contents.contains(b"bob rewrote it differently!".as_slice()));
    let folder = rig.folder_id;
    assert_eq!(rig.alice.lock().unwrap().conflicts().len(), 1);
    assert_eq!(rig.bob.lock().unwrap().conflicts().len(), 1);
    assert_eq!(rig.alice.lock().unwrap().conflicts()[0].folder_id, folder);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_sync_refuses_unpaired_missing_capability_and_unsolicited_manifest() {
    let mut rig = rig().await;
    rig.share();
    let empty_peers = HashSet::new();
    let unpaired = sync_with_peer(
        &rig.alice,
        &rig.a_sess,
        &mut rig.a_in,
        &empty_peers,
        CapabilitySet::default_desk(),
    )
    .await;
    assert!(matches!(unpaired, Err(DriveError::Unsolicited(_))));

    let denied = sync_with_peer(
        &rig.alice,
        &rig.a_sess,
        &mut rig.a_in,
        &rig.a_paired,
        CapabilitySet::empty(),
    )
    .await;
    assert!(matches!(denied, Err(DriveError::Access(_))));

    let mut kvm_only = CapabilitySet::empty();
    kvm_only.grant(Capability::Kvm);
    let denied = sync_with_peer(
        &rig.bob,
        &rig.b_sess,
        &mut rig.b_in,
        &rig.b_paired,
        kvm_only,
    )
    .await;
    assert!(matches!(denied, Err(DriveError::Access(_))));

    // Bob injects a DriveManifest for a folder Alice never shared -> rejected as Unsolicited.
    let rogue_folder = Uuid::new_v4();
    let b_sess = Arc::clone(&rig.b_sess);
    let shared_meta = rig.alice.lock().unwrap().metas();
    tokio::spawn(async move {
        b_sess
            .send_control(&Envelope::DriveFolders(shared_meta))
            .await
            .unwrap();
        b_sess
            .send_control(&Envelope::DriveManifest(DriveSyncManifest {
                folder_id: rogue_folder,
                part: 0,
                last: true,
                records: vec![],
            }))
            .await
            .unwrap();
    });
    let res = sync_with_peer(
        &rig.alice,
        &rig.a_sess,
        &mut rig.a_in,
        &rig.a_paired,
        CapabilitySet::default_desk(),
    )
    .await;
    assert!(matches!(res, Err(DriveError::Unsolicited(_))));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_read_only_share_never_applies_remote_changes() {
    let mut rig = rig().await;
    fs::write(rig.a_dir.join("src.txt"), b"alice's").unwrap();
    let meta = rig
        .alice
        .lock()
        .unwrap()
        .add_folder(&rig.a_dir, "Docs", true)
        .unwrap();
    rig.bob
        .lock()
        .unwrap()
        .mirror_folder(&meta, &rig.b_dir)
        .unwrap();
    fs::write(rig.b_dir.join("intruder.txt"), b"bob's edit").unwrap();
    let (a, b) = rig.sync().await;
    assert_eq!(b.downloaded, 1);
    assert_eq!(a.downloaded, 0);
    assert!(!rig.a_dir.join("intruder.txt").exists());
    assert_eq!(fs::read(rig.b_dir.join("src.txt")).unwrap(), b"alice's");
}
