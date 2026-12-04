use crate::catalog::{CatalogSnapshot, Edition};
use crate::contracts::{
    DiagnosticObservation, InstallArchitecture, InstallConflict, Inventory, Observation,
    ProductObservation, WindowsEditionInfo,
};
use std::collections::{BTreeMap, BTreeSet};

pub trait RegistryReader: Send + Sync {
    fn c2r_values(&self, wow64: bool) -> BTreeMap<String, String>;
    fn uninstall_entries(&self) -> Vec<BTreeMap<String, String>>;
    fn windows_current_version(&self) -> BTreeMap<String, String>;
}

#[derive(Default, Clone)]
pub struct MockRegistryReader {
    c2r_native: BTreeMap<String, String>,
    c2r_wow64: BTreeMap<String, String>,
    uninstall: BTreeMap<String, BTreeMap<String, String>>,
    windows: BTreeMap<String, String>,
}

impl MockRegistryReader {
    pub fn set_c2r(&mut self, key: &str, value: &str) {
        self.c2r_native.insert(key.to_owned(), value.to_owned());
    }

    pub fn set_c2r_wow64(&mut self, key: &str, value: &str) {
        self.c2r_wow64.insert(key.to_owned(), value.to_owned());
    }

    pub fn set_uninstall_value(&mut self, subkey: &str, key: &str, value: &str) {
        self.uninstall
            .entry(subkey.to_owned())
            .or_default()
            .insert(key.to_owned(), value.to_owned());
    }

    pub fn set_windows_value(&mut self, key: &str, value: &str) {
        self.windows.insert(key.to_owned(), value.to_owned());
    }
}

impl RegistryReader for MockRegistryReader {
    fn c2r_values(&self, wow64: bool) -> BTreeMap<String, String> {
        if wow64 {
            self.c2r_wow64.clone()
        } else {
            self.c2r_native.clone()
        }
    }

    fn uninstall_entries(&self) -> Vec<BTreeMap<String, String>> {
        self.uninstall.values().cloned().collect()
    }

    fn windows_current_version(&self) -> BTreeMap<String, String> {
        self.windows.clone()
    }
}

#[derive(Default)]
pub struct WindowsRegistryReader;

impl RegistryReader for WindowsRegistryReader {
    fn c2r_values(&self, wow64: bool) -> BTreeMap<String, String> {
        read_reg_strings(r"SOFTWARE\Microsoft\Office\ClickToRun\Configuration", wow64)
    }

    fn uninstall_entries(&self) -> Vec<BTreeMap<String, String>> {
        let mut entries = Vec::new();
        for wow64 in [false, true] {
            for subkey in enum_subkeys(
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
                wow64,
            ) {
                let full = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{subkey}");
                let values = read_reg_strings(&full, wow64);
                if values.contains_key("OfficePackageVersion")
                    || values.contains_key("OfficeProductReleaseIds")
                    || values.get("DisplayName").is_some_and(|n| {
                        n.contains("Microsoft")
                            && (n.contains("Office")
                                || n.contains("365")
                                || n.contains("Visio")
                                || n.contains("Project"))
                    })
                {
                    entries.push(values);
                }
            }
        }
        entries
    }

    fn windows_current_version(&self) -> BTreeMap<String, String> {
        read_reg_strings(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", false)
    }
}

#[cfg(windows)]
fn read_reg_strings(subkey: &str, wow64_32: bool) -> BTreeMap<String, String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
        KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_SZ,
    };

    let mut out = BTreeMap::new();
    let wide_key: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    let sam = KEY_READ
        | if wow64_32 {
            KEY_WOW64_32KEY
        } else {
            KEY_WOW64_64KEY
        };
    let status = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide_key.as_ptr(), 0, sam, &mut hkey) };
    if status != 0 || hkey.is_null() {
        return out;
    }

    let mut index = 0u32;
    loop {
        let mut name_buf = [0u16; 256];
        let mut name_len = name_buf.len() as u32;
        let mut data_buf = [0u8; 2048];
        let mut data_len = data_buf.len() as u32;
        let mut reg_type = 0u32;
        let res = unsafe {
            RegEnumValueW(
                hkey,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                std::ptr::null_mut(),
                &mut reg_type,
                data_buf.as_mut_ptr(),
                &mut data_len,
            )
        };
        if res != 0 {
            break;
        }
        if reg_type == REG_SZ && data_len >= 2 {
            let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let u16_slice = unsafe {
                std::slice::from_raw_parts(data_buf.as_ptr().cast::<u16>(), (data_len as usize) / 2)
            };
            let trimmed = u16_slice
                .iter()
                .position(|&c| c == 0)
                .map(|pos| &u16_slice[..pos])
                .unwrap_or(u16_slice);
            out.insert(name, String::from_utf16_lossy(trimmed));
        }
        index += 1;
    }

    unsafe {
        RegCloseKey(hkey);
    }
    out
}

#[cfg(windows)]
fn enum_subkeys(subkey: &str, wow64_32: bool) -> Vec<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
        KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    };

    let mut out = Vec::new();
    let wide_key: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    let sam = KEY_READ
        | if wow64_32 {
            KEY_WOW64_32KEY
        } else {
            KEY_WOW64_64KEY
        };
    let status = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide_key.as_ptr(), 0, sam, &mut hkey) };
    if status != 0 || hkey.is_null() {
        return out;
    }

    let mut index = 0u32;
    loop {
        let mut name_buf = [0u16; 256];
        let mut name_len = name_buf.len() as u32;
        let res = unsafe {
            RegEnumKeyExW(
                hkey,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if res != 0 {
            break;
        }
        out.push(String::from_utf16_lossy(&name_buf[..name_len as usize]));
        index += 1;
    }

    unsafe {
        RegCloseKey(hkey);
    }
    out
}

#[cfg(not(windows))]
fn read_reg_strings(_subkey: &str, _wow64_32: bool) -> BTreeMap<String, String> {
    BTreeMap::new()
}

#[cfg(not(windows))]
fn enum_subkeys(_subkey: &str, _wow64_32: bool) -> Vec<String> {
    Vec::new()
}

fn parse_arch(platform: Option<&str>, wow64: bool) -> Option<InstallArchitecture> {
    match platform.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("x64") | Some("amd64") => Some(InstallArchitecture::X64),
        Some("x86") | Some("win32") => Some(InstallArchitecture::X86),
        _ if wow64 => Some(InstallArchitecture::X86),
        _ => None,
    }
}

fn split_release_ids(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn suite_included_apps(sku: &str) -> &'static [&'static str] {
    let lower = sku.to_ascii_lowercase();
    if lower.contains("proplus") || lower.contains("o365proplus") || lower.contains("mondo") {
        &[
            "Word",
            "Excel",
            "PowerPoint",
            "Outlook",
            "OneNote",
            "Access",
            "Publisher",
        ]
    } else if lower.contains("professional") {
        &[
            "Word",
            "Excel",
            "PowerPoint",
            "Outlook",
            "OneNote",
            "Access",
            "Publisher",
        ]
    } else if lower.contains("homebusiness") {
        &["Word", "Excel", "PowerPoint", "Outlook", "OneNote"]
    } else if lower.contains("homestudent") {
        &["Word", "Excel", "PowerPoint", "OneNote"]
    } else if lower.contains("standard") {
        &[
            "Word",
            "Excel",
            "PowerPoint",
            "Outlook",
            "OneNote",
            "Publisher",
        ]
    } else {
        &[]
    }
}

fn normalize_windows_product_name(raw: &str, build_number: Option<&str>) -> String {
    let build = build_number.and_then(|b| b.trim().parse::<u32>().ok());
    if build.is_some_and(|b| b >= 22000) && raw.starts_with("Windows 10") {
        return raw.replacen("Windows 10", "Windows 11", 1);
    }
    raw.to_owned()
}

fn select_best_matching_edition<'a>(
    snap: &'a CatalogSnapshot,
    sku: &str,
    version_to_report: Option<&str>,
) -> Option<&'a Edition> {
    let is_o365_sku = sku.to_ascii_lowercase().starts_with("o365");
    let major_is_15 = version_to_report.is_some_and(|v| v.trim_start().starts_with("15."));

    snap.editions
        .values()
        .filter(|ed| ed.sku.eq_ignore_ascii_case(sku))
        .max_by_key(|ed| {
            let gen = snap
                .products
                .get(&ed.product_id)
                .map(|p| p.generation.as_str())
                .unwrap_or("");
            let score = if is_o365_sku && !major_is_15 && gen == "365" {
                100
            } else if major_is_15 && gen == "2013" {
                100
            } else if !major_is_15 && gen != "2013" {
                match gen {
                    "365" => 90,
                    "2024" => 80,
                    "2021" => 70,
                    "2019" => 60,
                    "2016" => 50,
                    _ => 40,
                }
            } else {
                10
            };
            (score, ed.id.as_str())
        })
}

pub fn scan_inventory_with(
    reader: &dyn RegistryReader,
    catalog: Option<&CatalogSnapshot>,
    observed_at: u64,
) -> Inventory {
    let uninstall = reader.uninstall_entries();
    let win_raw = reader.windows_current_version();
    let windows = if win_raw.is_empty() {
        None
    } else {
        let build_number = win_raw.get("CurrentBuildNumber").cloned();
        let product_name = win_raw
            .get("ProductName")
            .map(|raw| normalize_windows_product_name(raw, build_number.as_deref()));
        Some(WindowsEditionInfo {
            product_name,
            edition_id: win_raw.get("EditionID").cloned(),
            display_version: win_raw.get("DisplayVersion").cloned(),
            build_number,
        })
    };

    let mut observations: Vec<ProductObservation> = Vec::new();
    let mut seen_products: BTreeSet<(String, Option<String>)> = BTreeSet::new();

    for (wow64, hive_label) in [(false, "HKLM\\C2R"), (true, "HKLM\\WOW6432Node\\C2R")] {
        let c2r = reader.c2r_values(wow64);
        if c2r.is_empty() {
            continue;
        }
        let mut release_ids = BTreeSet::new();
        if let Some(raw) = c2r.get("ProductReleaseIds") {
            for sku in split_release_ids(raw) {
                release_ids.insert(sku);
            }
        }
        for entry in &uninstall {
            if let Some(raw) = entry.get("OfficeProductReleaseIds") {
                for sku in split_release_ids(raw) {
                    release_ids.insert(sku);
                }
            }
        }

        let arch = parse_arch(c2r.get("Platform").map(String::as_str), wow64);
        let install_path = c2r
            .get("ClientFolder")
            .or_else(|| c2r.get("InstallationPath"))
            .cloned();
        let locale = c2r.get("ClientCulture").cloned();
        let version_to_report = c2r.get("VersionToReport").cloned();

        for sku in release_ids {
            let package_version = uninstall
                .iter()
                .find(|entry| {
                    entry
                        .get("OfficeProductReleaseIds")
                        .is_some_and(|ids| split_release_ids(ids).contains(&sku))
                })
                .and_then(|entry| entry.get("OfficePackageVersion").cloned())
                .or_else(|| {
                    uninstall
                        .iter()
                        .find_map(|entry| entry.get("OfficePackageVersion").cloned())
                });

            let matched_edition = catalog.and_then(|snap| {
                select_best_matching_edition(snap, &sku, version_to_report.as_deref())
            });
            let product_id = matched_edition
                .map(|ed| ed.product_id.clone())
                .unwrap_or_else(|| format!("sku:{}", sku.to_ascii_lowercase()));

            let mut evidence = vec![format!("{hive_label}: {sku}")];
            if let Some(pv) = &package_version {
                evidence.push(format!("OfficePackageVersion: {pv}"));
            } else if let Some(vtr) = &version_to_report {
                evidence.push(format!("VersionToReport: {vtr}"));
            }

            if seen_products.insert((product_id.clone(), Some(sku.clone()))) {
                observations.push(ProductObservation {
                    product_id: product_id.clone(),
                    edition_id: matched_edition.map(|ed| ed.id.clone()),
                    sku: Some(sku.clone()),
                    architecture: arch,
                    locale: locale.clone(),
                    install_path: install_path.clone(),
                    package_version: package_version.clone(),
                    version_to_report: version_to_report.clone(),
                    included_in_suite: None,
                    installation: Observation::Confirmed,
                    license: Observation::Unknown,
                    evidence,
                });
            }

            // Correlate standalone app products included inside this suite without faking standalone SKUs.
            if let Some(snap) = catalog {
                let included = matched_edition
                    .map(|ed| {
                        ed.included_apps
                            .iter()
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                    })
                    .filter(|apps| !apps.is_empty())
                    .unwrap_or_else(|| suite_included_apps(&sku).to_vec());

                for app_name in included {
                    for prod in snap.products.values() {
                        if prod.family.eq_ignore_ascii_case(app_name)
                            && seen_products.insert((prod.id.clone(), Some(sku.clone())))
                        {
                            observations.push(ProductObservation {
                                product_id: prod.id.clone(),
                                edition_id: None,
                                sku: None,
                                architecture: arch,
                                locale: locale.clone(),
                                install_path: install_path.clone(),
                                package_version: package_version.clone(),
                                version_to_report: version_to_report.clone(),
                                included_in_suite: Some(sku.clone()),
                                installation: Observation::Confirmed,
                                license: Observation::Unknown,
                                evidence: vec![format!("Incluído na suite {sku}")],
                            });
                        }
                    }
                }
            }
        }
    }

    Inventory {
        observed_at: Some(observed_at),
        products: observations,
        windows,
    }
}

pub fn scan_system_inventory(catalog: Option<&CatalogSnapshot>, observed_at: u64) -> Inventory {
    scan_inventory_with(&WindowsRegistryReader, catalog, observed_at)
}

fn is_project_obs(prod: &ProductObservation) -> bool {
    prod.product_id.to_ascii_lowercase().contains("project")
        || prod
            .sku
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("project"))
}

fn is_visio_obs(prod: &ProductObservation) -> bool {
    prod.product_id.to_ascii_lowercase().contains("visio")
        || prod
            .sku
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("visio"))
}

/// Applies the latest CAS diagnostic license observations onto a raw registry inventory.
pub fn correlate_inventory(mut inv: Inventory, diag: Option<&DiagnosticObservation>) -> Inventory {
    let Some(d) = diag else {
        return inv;
    };
    let office_refs: Vec<_> = d
        .installations
        .iter()
        .filter(|r| r.product_family == "office")
        .collect();

    let fallback_lic = if d.method_evidence.ohook_detected {
        Observation::Confirmed
    } else {
        d.office_license
    };

    for prod in &mut inv.products {
        if prod.installation != Observation::Confirmed {
            continue;
        }
        if office_refs.is_empty() {
            prod.license = fallback_lic;
            continue;
        }

        let matching: Vec<_> = if is_project_obs(prod) {
            office_refs
                .iter()
                .copied()
                .filter(|r| r.name.to_ascii_lowercase().contains("project"))
                .collect()
        } else if is_visio_obs(prod) {
            office_refs
                .iter()
                .copied()
                .filter(|r| r.name.to_ascii_lowercase().contains("visio"))
                .collect()
        } else {
            office_refs
                .iter()
                .copied()
                .filter(|r| {
                    let lower = r.name.to_ascii_lowercase();
                    !lower.contains("project") && !lower.contains("visio")
                })
                .collect()
        };

        if matching.is_empty() {
            // Product was not present in the diagnostic (e.g. installed after last scan);
            // never inherit Confirmed from another Office product.
            prod.license = Observation::Unknown;
        } else if d.method_evidence.ohook_detected
            || matching
                .iter()
                .any(|r| r.reported_license == Observation::Confirmed)
        {
            prod.license = Observation::Confirmed;
        } else if matching
            .iter()
            .any(|r| r.reported_license == Observation::Absent)
        {
            prod.license = Observation::Absent;
        } else {
            prod.license = Observation::Unknown;
        }
    }
    inv
}

fn is_addon_sku(sku: &str) -> bool {
    let lower = sku.to_ascii_lowercase();
    lower.contains("visio") || lower.contains("project")
}

pub fn check_install_conflict(
    target_edition_id: &str,
    target_arch: InstallArchitecture,
    inventory: &Inventory,
    catalog: Option<&CatalogSnapshot>,
) -> Option<InstallConflict> {
    let target = catalog.and_then(|snap| snap.editions.get(target_edition_id));
    let target_sku = target
        .map(|ed| ed.sku.as_str())
        .unwrap_or(target_edition_id);

    let mut installed_skus = Vec::new();
    let mut installed_arch = None;
    let mut arch_conflict = false;
    let mut edition_conflict = false;

    for obs in &inventory.products {
        if obs.installation != Observation::Confirmed || obs.included_in_suite.is_some() {
            continue;
        }
        let Some(sku) = obs.sku.as_deref() else {
            continue;
        };
        installed_skus.push(sku.to_owned());
        if let Some(a) = obs.architecture {
            installed_arch = Some(a);
            if a != target_arch {
                arch_conflict = true;
            }
        }
        let installed = catalog.and_then(|snap| {
            obs.edition_id
                .as_ref()
                .and_then(|id| snap.editions.get(id))
                .or_else(|| {
                    snap.editions
                        .values()
                        .find(|ed| ed.sku.eq_ignore_ascii_case(sku))
                })
        });
        let overlaps = match (target, installed) {
            (Some(target), Some(installed)) => target.included_apps.iter().any(|app| {
                !app.eq_ignore_ascii_case("OneDrive")
                    && installed
                        .included_apps
                        .iter()
                        .any(|other| app.eq_ignore_ascii_case(other))
            }),
            _ => !is_addon_sku(target_sku) && !is_addon_sku(sku),
        };
        if !sku.eq_ignore_ascii_case(target_sku) && overlaps {
            edition_conflict = true;
        }
    }

    if !arch_conflict && !edition_conflict {
        return None;
    }

    let reason = match (arch_conflict, edition_conflict) {
        (true, true) => "architectureAndEdition",
        (true, false) => "architecture",
        (false, true) => "edition",
        (false, false) => unreachable!(),
    }
    .to_owned();

    Some(InstallConflict {
        reason,
        installed_skus,
        installed_architecture: installed_arch,
    })
}

pub fn is_edition_installed(
    edition_id: &str,
    target_arch: InstallArchitecture,
    inventory: &Inventory,
    catalog: Option<&CatalogSnapshot>,
) -> bool {
    let target_sku = catalog
        .and_then(|snap| snap.editions.get(edition_id))
        .map(|ed| ed.sku.as_str())
        .unwrap_or(edition_id);

    inventory.products.iter().any(|obs| {
        obs.installation == Observation::Confirmed
            && obs.included_in_suite.is_none()
            && obs
                .sku
                .as_deref()
                .is_some_and(|sku| sku.eq_ignore_ascii_case(target_sku))
            && obs.architecture.is_none_or(|a| a == target_arch)
    })
}
