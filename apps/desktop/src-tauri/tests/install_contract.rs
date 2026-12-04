use massdesk_core::catalog::{
    Architecture, CatalogSnapshot, Edition, Media, Product, SourceRevision, Variant, CATALOG_URL,
};
use massdesk_core::contracts::{
    DiagnosticMethodEvidence, DiagnosticObservation, DownloadJob, DownloadPhase,
    InstallArchitecture, Observation, ProcessOutcome,
};
use massdesk_core::install::inventory::{
    check_install_conflict, correlate_inventory, scan_inventory_with, MockRegistryReader,
};
use massdesk_core::install::mount::{resolve_img_setup, MockVolumeMounter, MountError};
use massdesk_core::install::runner::{
    InstallError, InstallManager, MockNotifier, MockProcessRunner, SpawnedExit,
};
use massdesk_core::storage::db::RefreshUpdate;
use massdesk_core::storage::{resolve_app_paths, Database, DownloadFile};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(name: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("massdesk-inst-test-{name}-{nonce}"));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn test_catalog() -> CatalogSnapshot {
    let source = SourceRevision::from_body(CATALOG_URL, 1_700_000_000, b"html");
    let mut locales = BTreeMap::new();
    locales.insert("pt-pt".into(), "Portuguese (Portugal)".into());

    let mut products = BTreeMap::new();
    products.insert(
        "office-2024".into(),
        Product {
            id: "office-2024".into(),
            family: "Office".into(),
            generation: "2024".into(),
        },
    );
    products.insert(
        "word-2024".into(),
        Product {
            id: "word-2024".into(),
            family: "Word".into(),
            generation: "2024".into(),
        },
    );
    products.insert(
        "visio-2024".into(),
        Product {
            id: "visio-2024".into(),
            family: "Visio".into(),
            generation: "2024".into(),
        },
    );

    let mut editions = BTreeMap::new();
    editions.insert(
        "office-2024-proplus".into(),
        Edition {
            id: "office-2024-proplus".into(),
            product_id: "office-2024".into(),
            sku: "ProPlus2024Retail".into(),
            channel: "Current".into(),
            included_apps: vec!["Word".into(), "Excel".into(), "PowerPoint".into()],
            locales: BTreeSet::from(["pt-pt".into()]),
        },
    );
    editions.insert(
        "word-2024-retail".into(),
        Edition {
            id: "word-2024-retail".into(),
            product_id: "word-2024".into(),
            sku: "Word2024Retail".into(),
            channel: "Current".into(),
            included_apps: vec!["Word".into()],
            locales: BTreeSet::from(["pt-pt".into()]),
        },
    );
    editions.insert(
        "visio-2024-pro".into(),
        Edition {
            id: "visio-2024-pro".into(),
            product_id: "visio-2024".into(),
            sku: "VisioPro2024Retail".into(),
            channel: "Current".into(),
            included_apps: vec!["Visio".into()],
            locales: BTreeSet::from(["pt-pt".into()]),
        },
    );

    let mut variants = BTreeMap::new();
    variants.insert(
        "v-exe".into(),
        Variant {
            id: "v-exe".into(),
            edition_id: "office-2024-proplus".into(),
            locale: "pt-pt".into(),
            architecture: Architecture::X64,
            media: Media::Online,
            url: "https://c2rsetup.officeapps.live.com/c2r/download.aspx".into(),
            source_sha256: source.sha256.clone(),
        },
    );
    variants.insert(
        "v-img".into(),
        Variant {
            id: "v-img".into(),
            edition_id: "office-2024-proplus".into(),
            locale: "pt-pt".into(),
            architecture: Architecture::Dual,
            media: Media::Offline,
            url: "https://officecdn.microsoft.com/db/ProPlus2024Retail.img".into(),
            source_sha256: source.sha256.clone(),
        },
    );

    CatalogSnapshot {
        source,
        locales,
        products,
        editions,
        variants,
        unresolved: BTreeSet::new(),
        resolved_matrix_cells: BTreeSet::new(),
        withheld: Vec::new(),
    }
}

fn completed_job(
    db: &Arc<Mutex<Database>>,
    downloads_dir: &PathBuf,
    snapshot: &CatalogSnapshot,
    id: &str,
    variant_id: &str,
    arch: InstallArchitecture,
    file_name: &str,
) -> DownloadJob {
    let variant = snapshot.variants.get(variant_id).unwrap().clone();
    let job_dir = format!("job-{id}");
    let dir = downloads_dir.join(&job_dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(file_name), b"fake-installer").unwrap();

    let job = DownloadJob {
        id: id.into(),
        variant_id: variant.id.clone(),
        product_id: "office-2024".into(),
        edition_id: variant.edition_id.clone(),
        install_architecture: arch,
        variant,
        catalog_revision: snapshot.source.clone(),
        job_dir: job_dir.clone(),
        file_name: file_name.into(),
        phase: DownloadPhase::Completed,
        downloaded_bytes: 14,
        total_bytes: Some(14),
        bytes_per_sec: None,
        etag: None,
        last_modified: None,
        error: None,
        created_at: 100,
        updated_at: 100,
    };

    let guard = db.lock().unwrap();
    guard.save_download_job(&job).unwrap();
    guard
        .register_download_file(
            downloads_dir,
            &DownloadFile::new(&job_dir, file_name).unwrap(),
        )
        .unwrap();
    job
}

#[test]
fn c2r_inventory_correlates_package_version_x86_on_x64_and_included_apps_in_suite() {
    let snapshot = test_catalog();
    let mut reg = MockRegistryReader::default();

    // Office x86 installed on x64 host under WOW6432Node, with spaces in path and OfficePackageVersion.
    reg.set_c2r_wow64("ProductReleaseIds", "ProPlus2024Retail");
    reg.set_c2r_wow64("Platform", "x86");
    reg.set_c2r_wow64(
        "ClientFolder",
        r"C:\Program Files (x86)\Microsoft Office\root",
    );
    reg.set_c2r_wow64("ClientCulture", "pt-pt");
    reg.set_c2r_wow64("VersionToReport", "16.0.17928.20114");
    reg.set_uninstall_value(
        "ProPlus2024Retail - pt-pt",
        "OfficePackageVersion",
        "16.0.17928.20156",
    );
    reg.set_uninstall_value(
        "ProPlus2024Retail - pt-pt",
        "OfficeProductReleaseIds",
        "ProPlus2024Retail",
    );
    reg.set_windows_value("ProductName", "Windows 11 Pro");
    reg.set_windows_value("EditionID", "Professional");

    let inv = scan_inventory_with(&reg, Some(&snapshot), 1_700_000_100);
    assert_eq!(inv.observed_at, Some(1_700_000_100));
    assert_eq!(
        inv.windows.as_ref().and_then(|w| w.edition_id.as_deref()),
        Some("Professional")
    );

    let office = inv
        .products
        .iter()
        .find(|p| p.product_id == "office-2024")
        .unwrap();
    assert_eq!(office.installation, Observation::Confirmed);
    assert_eq!(office.license, Observation::Unknown);
    assert_eq!(office.architecture, Some(InstallArchitecture::X86));
    assert_eq!(
        office.install_path.as_deref(),
        Some(r"C:\Program Files (x86)\Microsoft Office\root")
    );
    assert_eq!(office.package_version.as_deref(), Some("16.0.17928.20156"));

    // Individual app Word is marked as included in ProPlus2024Retail without faking standalone SKU.
    let word = inv
        .products
        .iter()
        .find(|p| p.product_id == "word-2024")
        .unwrap();
    assert_eq!(word.installation, Observation::Confirmed);
    assert_eq!(word.included_in_suite.as_deref(), Some("ProPlus2024Retail"));
    assert_eq!(word.license, Observation::Unknown);
}

#[test]
fn conflict_uses_the_observed_edition_when_skus_repeat() {
    let mut snapshot = test_catalog();
    let mut excel = snapshot.editions["word-2024-retail"].clone();
    excel.id = "excel-2024-retail".into();
    excel.sku = "Excel2024Retail".into();
    excel.included_apps = vec!["Excel".into()];
    snapshot.editions.insert(excel.id.clone(), excel);
    let mut reg = MockRegistryReader::default();
    reg.set_c2r("ProductReleaseIds", "Word2024Retail");
    reg.set_c2r("Platform", "x64");
    let inv = scan_inventory_with(&reg, Some(&snapshot), 100);
    let mut legacy = snapshot.editions["word-2024-retail"].clone();
    legacy.id = "a-legacy".into();
    legacy.included_apps = vec!["Excel".into()];
    snapshot.editions.insert(legacy.id.clone(), legacy);
    assert!(check_install_conflict(
        "excel-2024-retail",
        InstallArchitecture::X64,
        &inv,
        Some(&snapshot)
    )
    .is_none());
}

#[test]
fn separate_office_apps_can_coexist_but_overlapping_editions_warn() {
    let mut snapshot = test_catalog();
    let mut excel = snapshot.editions["word-2024-retail"].clone();
    excel.id = "excel-2024-retail".into();
    excel.sku = "Excel2024Retail".into();
    excel.included_apps = vec!["Excel".into()];
    snapshot.editions.insert(excel.id.clone(), excel);
    let mut reg = MockRegistryReader::default();
    reg.set_c2r("ProductReleaseIds", "Word2024Retail");
    reg.set_c2r("Platform", "x64");
    let inv = scan_inventory_with(&reg, Some(&snapshot), 100);
    assert!(check_install_conflict(
        "excel-2024-retail",
        InstallArchitecture::X64,
        &inv,
        Some(&snapshot)
    )
    .is_none());
    let conflict = check_install_conflict(
        "office-2024-proplus",
        InstallArchitecture::X64,
        &inv,
        Some(&snapshot),
    )
    .unwrap();
    assert_eq!(conflict.reason, "edition");
    let conflict = check_install_conflict(
        "excel-2024-retail",
        InstallArchitecture::X86,
        &inv,
        Some(&snapshot),
    )
    .unwrap();
    assert_eq!(conflict.reason, "architecture");
}

#[test]
fn pre_install_conflict_detects_incompatible_edition_and_architecture() {
    let snapshot = test_catalog();
    let mut reg = MockRegistryReader::default();
    reg.set_c2r("ProductReleaseIds", "O365ProPlusRetail");
    reg.set_c2r("Platform", "x64");
    let inv = scan_inventory_with(&reg, Some(&snapshot), 100);

    let conflict_arch = check_install_conflict(
        "office-2024-proplus",
        InstallArchitecture::X86,
        &inv,
        Some(&snapshot),
    );
    assert_eq!(conflict_arch.unwrap().reason, "architectureAndEdition");

    let conflict_edition = check_install_conflict(
        "office-2024-proplus",
        InstallArchitecture::X64,
        &inv,
        Some(&snapshot),
    );
    assert_eq!(conflict_edition.unwrap().reason, "edition");
}

#[test]
fn img_layout_resolution_supports_variable_drive_letter_and_rejects_unknown_layout() {
    let temp = TempDirGuard::new("img-layout");
    let mount_root = temp.path.join("Mounted Volume Z");
    fs::create_dir_all(mount_root.join("Office\\Data")).unwrap();
    fs::write(mount_root.join("Office\\Setup64.exe"), b"setup64").unwrap();
    fs::write(mount_root.join("Office\\Setup32.exe"), b"setup32").unwrap();
    fs::write(mount_root.join("setup.exe"), b"rootsetup").unwrap();

    let x64 = resolve_img_setup(&mount_root, InstallArchitecture::X64).unwrap();
    assert_eq!(x64, mount_root.join("Office\\Setup64.exe"));
    let x86 = resolve_img_setup(&mount_root, InstallArchitecture::X86).unwrap();
    assert_eq!(x86, mount_root.join("Office\\Setup32.exe"));

    // Unknown layout with random unrelated exe must be rejected.
    let bad_root = temp.path.join("Unknown Mount");
    fs::create_dir_all(&bad_root).unwrap();
    fs::write(bad_root.join("autorun.exe"), b"unrelated").unwrap();
    assert!(matches!(
        resolve_img_setup(&bad_root, InstallArchitecture::X64),
        Err(MountError::UnsupportedLayout(_))
    ));
}

#[test]
fn bootstrapper_exiting_early_remains_pending_until_inventory_confirms_then_cleans_and_notifies() {
    let temp = TempDirGuard::new("early-exit");
    let paths = resolve_app_paths(Some(&temp.path), None).unwrap();
    fs::create_dir_all(&paths.data_dir).unwrap();
    fs::create_dir_all(&paths.downloads_dir).unwrap();
    let mut db = Database::open(&paths.data_dir.join("massdesk.sqlite3")).unwrap();
    let snapshot = test_catalog();
    db.save_refresh(RefreshUpdate::Accepted(snapshot.clone()), 100)
        .unwrap();
    let db = Arc::new(Mutex::new(db));

    let job = completed_job(
        &db,
        &paths.downloads_dir,
        &snapshot,
        "j1",
        "v-exe",
        InstallArchitecture::X64,
        "OfficeSetup.exe",
    );

    let reg = Arc::new(Mutex::new(MockRegistryReader::default()));
    let mounter = Arc::new(MockVolumeMounter::default());
    let runner = Arc::new(MockProcessRunner::default());
    let notifier = Arc::new(MockNotifier::default());

    runner.push_exit(SpawnedExit {
        pid: 4242,
        exit_code: Some(0),
    });

    let mgr = InstallManager::with_adapters(
        Arc::clone(&db),
        paths.downloads_dir.clone(),
        reg.clone(),
        mounter,
        runner,
        notifier.clone(),
    );

    let op = mgr.install(&job.id, true).unwrap();
    // Wait for bootstrapper exit observation.
    let mut latest = mgr.get_operation(&op.id).unwrap();
    for _ in 0..50 {
        latest = mgr.get_operation(&op.id).unwrap();
        if latest.process_outcome == ProcessOutcome::Exited {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Exit 0 alone did NOT confirm installation yet; installer files still exist!
    assert_eq!(latest.process_outcome, ProcessOutcome::Exited);
    assert!(!latest.installation_confirmed);
    assert!(latest.awaiting_inventory);
    assert!(paths
        .downloads_dir
        .join(&job.job_dir)
        .join(&job.file_name)
        .exists());
    assert!(notifier.messages().is_empty());

    // Now C2R background install completes in registry -> reconcile confirms, cleans files, and notifies!
    {
        let mut r = reg.lock().unwrap();
        r.set_c2r("ProductReleaseIds", "ProPlus2024Retail");
        r.set_c2r("Platform", "x64");
    }
    let summary = mgr.reconcile_operations().unwrap();
    assert_eq!(summary.cleaned_jobs, 1);
    let confirmed = mgr.get_operation(&op.id).unwrap();
    assert!(confirmed.installation_confirmed);
    assert!(!confirmed.awaiting_inventory);
    assert!(!paths
        .downloads_dir
        .join(&job.job_dir)
        .join(&job.file_name)
        .exists());
    assert_eq!(notifier.messages().len(), 1);
}

#[test]
fn volume_in_use_is_not_force_dismounted_and_reconcile_dismounts_when_free() {
    let temp = TempDirGuard::new("vol-busy");
    let paths = resolve_app_paths(Some(&temp.path), None).unwrap();
    fs::create_dir_all(&paths.data_dir).unwrap();
    fs::create_dir_all(&paths.downloads_dir).unwrap();
    let mut db = Database::open(&paths.data_dir.join("massdesk.sqlite3")).unwrap();
    let snapshot = test_catalog();
    db.save_refresh(RefreshUpdate::Accepted(snapshot.clone()), 100)
        .unwrap();
    let db = Arc::new(Mutex::new(db));

    let job = completed_job(
        &db,
        &paths.downloads_dir,
        &snapshot,
        "jimg",
        "v-img",
        InstallArchitecture::X86,
        "ProPlus2024Retail.img",
    );

    let mount_root = temp.path.join("Mounted Drive G");
    fs::create_dir_all(mount_root.join("Office")).unwrap();
    fs::write(mount_root.join("Office\\Setup32.exe"), b"setup32").unwrap();

    let reg = Arc::new(Mutex::new(MockRegistryReader::default()));
    let mounter = Arc::new(MockVolumeMounter::new(mount_root.clone()));
    mounter.set_busy(true);
    let runner = Arc::new(MockProcessRunner::default());
    let notifier = Arc::new(MockNotifier::default());
    runner.push_exit(SpawnedExit {
        pid: 777,
        exit_code: None, // Simulates lost exit observation across reopen
    });

    let mgr = InstallManager::with_adapters(
        Arc::clone(&db),
        paths.downloads_dir.clone(),
        reg.clone(),
        mounter.clone(),
        runner,
        notifier,
    );

    let op = mgr.install(&job.id, true).unwrap();
    // Wait for the detached runner observation to complete while the volume is still busy.
    for _ in 0..50 {
        if mgr.get_operation(&op.id).unwrap().process_outcome == ProcessOutcome::UnobservedAfterExit
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    // Installation confirmed in registry while volume is still busy.
    {
        let mut r = reg.lock().unwrap();
        r.set_c2r_wow64("ProductReleaseIds", "ProPlus2024Retail");
        r.set_c2r_wow64("Platform", "x86");
    }

    // Reconcile while volume is in use: must NOT force dismount or delete the mounted .img!
    let s1 = mgr.reconcile_operations().unwrap();
    assert_eq!(s1.dismounted_images, 0);
    assert_eq!(s1.cleaned_jobs, 0);
    assert!(mounter.is_mounted());
    assert!(paths
        .downloads_dir
        .join(&job.job_dir)
        .join(&job.file_name)
        .exists());

    // Volume becomes free -> next reconcile dismounts cleanly and cleans the .img!
    mounter.set_busy(false);
    let s2 = mgr.reconcile_operations().unwrap();
    assert_eq!(s2.dismounted_images, 1);
    assert_eq!(s2.cleaned_jobs, 1);
    assert!(!mounter.is_mounted());
    assert!(!paths
        .downloads_dir
        .join(&job.job_dir)
        .join(&job.file_name)
        .exists());
    let done = mgr.get_operation(&op.id).unwrap();
    assert!(done.installation_confirmed);
    assert_eq!(done.process_outcome, ProcessOutcome::UnobservedAfterExit);

    // Non-completed job cannot install.
    let incomplete_id = "missing-job";
    assert!(matches!(
        mgr.install(incomplete_id, false),
        Err(InstallError::JobNotFound(_))
    ));
}

#[test]
fn normalizes_windows_11_product_name_and_prefers_office_365_for_o365_sku() {
    let mut catalog = test_catalog();
    catalog.products.insert(
        "office/2013".into(),
        Product {
            id: "office/2013".into(),
            family: "Office".into(),
            generation: "2013".into(),
        },
    );
    catalog.products.insert(
        "office/365".into(),
        Product {
            id: "office/365".into(),
            family: "Office".into(),
            generation: "365".into(),
        },
    );
    catalog.editions.insert(
        "office/2013/o365proplusretail/retail".into(),
        Edition {
            id: "office/2013/o365proplusretail/retail".into(),
            product_id: "office/2013".into(),
            sku: "O365ProPlusRetail".into(),
            channel: "Retail".into(),
            included_apps: vec!["Word".into()],
            locales: BTreeSet::from(["pt-pt".into()]),
        },
    );
    catalog.editions.insert(
        "office/365/o365proplusretail/retail".into(),
        Edition {
            id: "office/365/o365proplusretail/retail".into(),
            product_id: "office/365".into(),
            sku: "O365ProPlusRetail".into(),
            channel: "Retail".into(),
            included_apps: vec!["Word".into()],
            locales: BTreeSet::from(["pt-pt".into()]),
        },
    );

    let mut reg = MockRegistryReader::default();
    reg.set_windows_value("ProductName", "Windows 10 Home");
    reg.set_windows_value("EditionID", "Core");
    reg.set_windows_value("DisplayVersion", "25H2");
    reg.set_windows_value("CurrentBuildNumber", "26200");
    reg.set_c2r("ProductReleaseIds", "O365ProPlusRetail");
    reg.set_c2r("Platform", "x64");
    reg.set_c2r("VersionToReport", "16.0.20625.20108");

    let inv = scan_inventory_with(&reg, Some(&catalog), 1_700_000_000);
    assert_eq!(
        inv.windows.as_ref().and_then(|w| w.product_name.as_deref()),
        Some("Windows 11 Home")
    );
    let suite = inv
        .products
        .iter()
        .find(|p| p.sku.as_deref() == Some("O365ProPlusRetail"))
        .expect("O365 suite detected");
    assert_eq!(suite.product_id, "office/365");

    let diag = DiagnosticObservation {
        id: "diag-ohook".into(),
        artifact_id: "cas-powershell".into(),
        commit: "5d2f48b18af15719a289c3de860af87ce2063838".into(),
        adapter_version: 1,
        process_outcome: ProcessOutcome::Exited,
        exit_code: Some(0),
        overall_license: Observation::Confirmed,
        windows_license: Observation::Confirmed,
        office_license: Observation::Confirmed,
        method_evidence: DiagnosticMethodEvidence {
            ohook_detected: true,
            hwid_detected: true,
            vnext_detected: false,
            notes: vec![],
        },
        installations: vec![],
        warnings: vec![],
        observed_at: 1_700_000_010,
        report_ref: "reports/cas.txt".into(),
        raw_excerpt: None,
    };
    let correlated = correlate_inventory(inv, Some(&diag));
    assert!(correlated
        .products
        .iter()
        .all(|p| p.license == Observation::Confirmed));
}

#[test]
fn manual_external_install_reconciles_completed_job_cleans_and_notifies() {
    let temp = TempDirGuard::new("manual-install");
    let paths = resolve_app_paths(Some(&temp.path), None).unwrap();
    fs::create_dir_all(&paths.data_dir).unwrap();
    fs::create_dir_all(&paths.downloads_dir).unwrap();
    let mut db = Database::open(&paths.data_dir.join("massdesk.sqlite3")).unwrap();
    let snapshot = test_catalog();
    db.save_refresh(RefreshUpdate::Accepted(snapshot.clone()), 100)
        .unwrap();
    let db = Arc::new(Mutex::new(db));

    let job = completed_job(
        &db,
        &paths.downloads_dir,
        &snapshot,
        "j-manual",
        "v-exe",
        InstallArchitecture::X64,
        "OfficeSetup.exe",
    );

    let reg = Arc::new(Mutex::new(MockRegistryReader::default()));
    let mounter = Arc::new(MockVolumeMounter::default());
    let runner = Arc::new(MockProcessRunner::default());
    let notifier = Arc::new(MockNotifier::default());

    let mgr = InstallManager::with_adapters(
        Arc::clone(&db),
        paths.downloads_dir.clone(),
        reg.clone(),
        mounter,
        runner,
        notifier.clone(),
    );

    assert!(mgr.has_pending_reconciliation());
    let initial_inv = mgr.scan_inventory().unwrap();
    assert!(!mgr.needs_reconciliation_for_inventory(&initial_inv));

    // User runs OfficeSetup.exe manually outside MassDesk (no Operation row exists).
    {
        let mut r = reg.lock().unwrap();
        r.set_c2r("ProductReleaseIds", "ProPlus2024Retail");
        r.set_c2r("Platform", "x64");
    }

    let updated_inv = mgr.scan_inventory().unwrap();
    assert!(mgr.needs_reconciliation_for_inventory(&updated_inv));

    let summary = mgr.reconcile_live_operations().unwrap();
    assert_eq!(summary.cleaned_jobs, 1);
    assert!(!paths
        .downloads_dir
        .join(&job.job_dir)
        .join(&job.file_name)
        .exists());
    assert_eq!(notifier.messages().len(), 1);
    let refreshed_job = db
        .lock()
        .unwrap()
        .get_download_job(&job.id)
        .unwrap()
        .unwrap();
    assert_eq!(refreshed_job.phase, DownloadPhase::Cancelled);
    assert!(!mgr.has_pending_reconciliation());
}

#[test]
fn correlate_inventory_does_not_mark_newly_installed_project_activated_from_stale_o365_diagnostic()
{
    let mut catalog = test_catalog();
    catalog.products.insert(
        "project-2024".into(),
        Product {
            id: "project-2024".into(),
            family: "Project".into(),
            generation: "2024".into(),
        },
    );
    catalog.editions.insert(
        "project-2024-pro".into(),
        Edition {
            id: "project-2024-pro".into(),
            product_id: "project-2024".into(),
            sku: "ProjectProRetail".into(),
            channel: "Current".into(),
            included_apps: vec!["Project".into()],
            locales: BTreeSet::from(["pt-pt".into()]),
        },
    );

    let mut reg = MockRegistryReader::default();
    reg.set_c2r("ProductReleaseIds", "ProPlus2024Retail,ProjectProRetail");
    reg.set_c2r("Platform", "x64");

    let inv = scan_inventory_with(&reg, Some(&catalog), 1_700_000_200);
    let diag = DiagnosticObservation {
        id: "diag-old-o365".into(),
        artifact_id: "cas-powershell".into(),
        commit: "5d2f48b18af15719a289c3de860af87ce2063838".into(),
        adapter_version: 1,
        process_outcome: ProcessOutcome::Exited,
        exit_code: Some(0),
        overall_license: Observation::Confirmed,
        windows_license: Observation::Confirmed,
        office_license: Observation::Confirmed,
        method_evidence: DiagnosticMethodEvidence {
            ohook_detected: true,
            hwid_detected: true,
            vnext_detected: false,
            notes: vec![],
        },
        installations: vec![massdesk_core::contracts::DiagnosticInstallationRef {
            name: "Office 24, ProPlus2024R_Grace edition".into(),
            architecture: None,
            reported_license: Observation::Absent,
            raw_status: Some("Grace".into()),
            product_family: "office".into(),
        }],
        warnings: vec![],
        observed_at: 1_700_000_000,
        report_ref: "reports/cas.txt".into(),
        raw_excerpt: None,
    };

    let correlated = correlate_inventory(inv, Some(&diag));
    let office = correlated
        .products
        .iter()
        .find(|p| p.product_id == "office-2024")
        .unwrap();
    let project = correlated
        .products
        .iter()
        .find(|p| p.product_id == "project-2024")
        .unwrap();

    assert_eq!(office.license, Observation::Confirmed);
    assert_eq!(project.license, Observation::Unknown);
}
