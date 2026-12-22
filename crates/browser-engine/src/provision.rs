// First-run provisioning of the pinned Obscura set into the cache the
// Rust lookup already reads (see browser::find_verified_obscura).
// No-op on every hit or explicit user choice; downloads the pinned
// upstream zip only on a true miss, verifies it, and publishes the
// verified set by atomic rename. A corrupt pre-existing cache leaf is
// refused by name, never deleted or downloaded over.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::browser::{
    find_verified_obscura, obscura_pin_for, verify_obscura_pin, verify_obscura_siblings,
    OBSCURA_CACHE_ENV, OBSCURA_ENV, OBSCURA_EXE_NAME, OBSCURA_PINNED_FILES, PINNED_OBSCURA_VERSION,
    PINNED_OBSCURA_ZIP_SHA256, PINNED_OBSCURA_ZIP_SHORT8, PINNED_OBSCURA_ZIP_SIZE,
    PINNED_OBSCURA_ZIP_URL,
};

/// Whole-transfer bound for the pinned zip download.
const PROVISION_TOTAL_TIMEOUT: Duration = Duration::from_secs(600);
/// Per-read bound; no body data for this long aborts the download.
const PROVISION_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

const PROVISION_ERR_PREFIX: &str = "obscura provisioning failed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProvisionDecision {
    Skip,
    Provision,
    RefuseCorrupt,
}

#[derive(Clone, Copy, Debug, Default)]
struct ProvisionInputs {
    cdp_url_set: bool,
    env_exe_set: bool,
    adjacent_exists: bool,
    candidate_verified: bool,
    leaf_exists: bool,
    leaf_verified: bool,
    leaf_empty: bool,
}

fn decide(inputs: &ProvisionInputs) -> ProvisionDecision {
    if inputs.cdp_url_set
        || inputs.env_exe_set
        || inputs.candidate_verified
        || inputs.adjacent_exists
        || inputs.leaf_verified
    {
        return ProvisionDecision::Skip;
    }
    if inputs.leaf_exists && !inputs.leaf_empty {
        return ProvisionDecision::RefuseCorrupt;
    }
    ProvisionDecision::Provision
}

fn env_nonempty(key: &str) -> bool {
    std::env::var(key)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

/// Cache root exactly as find_verified_obscura resolves it.
fn obscura_cache_root() -> Option<PathBuf> {
    match std::env::var(OBSCURA_CACHE_ENV) {
        Ok(v) if !v.trim().is_empty() => Some(PathBuf::from(v.trim())),
        _ => match std::env::var("LOCALAPPDATA") {
            Ok(local) if !local.trim().is_empty() => {
                Some(PathBuf::from(local.trim()).join("gladius/obscura"))
            }
            _ => None,
        },
    }
}

fn obscura_leaf_name() -> String {
    format!("{PINNED_OBSCURA_VERSION}-{PINNED_OBSCURA_ZIP_SHORT8}")
}

/// Exe-adjacent candidates in find_verified_obscura order (existence probe only).
fn adjacent_obscura_paths() -> Vec<PathBuf> {
    match std::env::current_exe() {
        Ok(exe) => match exe.parent() {
            Some(dir) => vec![
                dir.join(OBSCURA_EXE_NAME),
                dir.join("obscura").join(OBSCURA_EXE_NAME),
            ],
            None => Vec::new(),
        },
        Err(_) => Vec::new(),
    }
}

fn leaf_is_empty(leaf: &Path) -> bool {
    if !leaf.is_dir() {
        return false;
    }
    match std::fs::read_dir(leaf) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => false,
    }
}

/// Removes `leaf` only when it is an empty directory. Returns true when removed.
fn remove_empty_leaf_dir(leaf: &Path) -> bool {
    if !leaf_is_empty(leaf) {
        return false;
    }
    std::fs::remove_dir(leaf).is_ok()
}

fn provision_err(reason: String, leaf: &Path) -> String {
    hand_log::error(
        module_path!(),
        format_args!(
            "{PROVISION_ERR_PREFIX}: {reason} (url={PINNED_OBSCURA_ZIP_URL}, leaf={})",
            leaf.display()
        ),
    );
    format!("{PROVISION_ERR_PREFIX}: {reason}")
}

/// No-op unless the pinned Obscura set is missing everywhere the
/// existing lookup looks. Hooks into launch_owned_obscura_once ahead
/// of find_verified_obscura, whose errors still stand for every
/// skip case (explicit env path, corrupt adjacent exe).
pub(crate) async fn provision_obscura_if_miss() -> Result<(), String> {
    let cdp_url_set = env_nonempty("GLADIUS_CDP_URL");
    let env_exe_set = env_nonempty(OBSCURA_ENV);
    if cdp_url_set || env_exe_set {
        return Ok(());
    }
    let root = obscura_cache_root();
    let leaf = root
        .as_ref()
        .map(|r| r.join(obscura_leaf_name()))
        .unwrap_or_else(|| PathBuf::from(obscura_leaf_name()));
    let candidate_verified = find_verified_obscura().is_ok();
    let adjacent_exists = adjacent_obscura_paths().iter().any(|p| p.is_file());
    let leaf_exists = leaf.exists();
    let leaf_empty = leaf_is_empty(&leaf);
    let leaf_verified = !candidate_verified
        && !adjacent_exists
        && leaf_exists
        && leaf.is_dir()
        && verify_obscura_siblings(&leaf).is_ok();
    let inputs = ProvisionInputs {
        cdp_url_set,
        env_exe_set,
        adjacent_exists,
        candidate_verified,
        leaf_exists,
        leaf_verified,
        leaf_empty,
    };
    match decide(&inputs) {
        ProvisionDecision::Skip => Ok(()),
        ProvisionDecision::RefuseCorrupt => Err(provision_err(
            format!(
                "refusing corrupt or partial obscura cache at {}; delete or fix \
                 that directory, set {OBSCURA_ENV} to a verified pinned \
                 obscura.exe, set {OBSCURA_CACHE_ENV} to a verified cache \
                 root, or set HAND_BROWSER=chromium",
                leaf.display()
            ),
            &leaf,
        )),
        ProvisionDecision::Provision => match root {
            Some(root) => download_and_publish(&root, &leaf)
                .await
                .map_err(|reason| provision_err(reason, &leaf)),
            None => Err(provision_err(
                format!(
                    "cannot resolve the obscura cache root: LOCALAPPDATA is \
                     unset and {OBSCURA_CACHE_ENV} is unset; set \
                     {OBSCURA_CACHE_ENV} to choose the cache root"
                ),
                &leaf,
            )),
        },
    }
}

/// Verifies a downloaded zip file against explicit expected size + SHA-256.
pub(crate) fn verify_zip_file(
    path: &Path,
    expected_sha256: &str,
    expected_size: u64,
) -> Result<(), String> {
    verify_obscura_pin(path, expected_sha256, expected_size)
}

async fn download_and_publish(cache_root: &Path, leaf: &Path) -> Result<(), String> {
    std::fs::create_dir_all(cache_root)
        .map_err(|e| format!("create obscura cache root {}: {e}", cache_root.display()))?;
    let tmp_zip = tempfile::NamedTempFile::new_in(cache_root).map_err(|e| {
        format!(
            "create temp zip in obscura cache root {}: {e}",
            cache_root.display()
        )
    })?;
    let zip_path = tmp_zip.path().to_path_buf();
    let (size, fetched_sha) = crate::fetch::http_get_to_file(
        PINNED_OBSCURA_ZIP_URL,
        &zip_path,
        PINNED_OBSCURA_ZIP_SIZE,
        PROVISION_TOTAL_TIMEOUT,
        PROVISION_IDLE_TIMEOUT,
    )
    .await
    .map_err(|e| {
        format!(
            "download {PINNED_OBSCURA_ZIP_URL} to {}: {e}",
            zip_path.display()
        )
    })?;
    if size != PINNED_OBSCURA_ZIP_SIZE {
        return Err(format!(
            "downloaded zip {} is {size} bytes, pinned size is \
             {PINNED_OBSCURA_ZIP_SIZE}",
            zip_path.display()
        ));
    }
    if fetched_sha != PINNED_OBSCURA_ZIP_SHA256 {
        return Err(format!(
            "downloaded zip {} sha256 {fetched_sha} != pinned sha256 \
             {PINNED_OBSCURA_ZIP_SHA256}",
            zip_path.display()
        ));
    }
    verify_zip_file(
        &zip_path,
        PINNED_OBSCURA_ZIP_SHA256,
        PINNED_OBSCURA_ZIP_SIZE,
    )
    .map_err(|e| format!("zip verification failed for {}: {e}", zip_path.display()))?;
    let staging = tempfile::tempdir_in(cache_root).map_err(|e| {
        format!(
            "create staging dir in obscura cache root {}: {e}",
            cache_root.display()
        )
    })?;
    extract_zip(&zip_path, staging.path()).map_err(|e| {
        format!(
            "extract {} into staging {}: {e}",
            zip_path.display(),
            staging.path().display()
        )
    })?;
    verify_obscura_siblings(staging.path()).map_err(|e| {
        format!(
            "staged obscura verification failed in {}: {e}",
            staging.path().display()
        )
    })?;
    drop(tmp_zip);
    let staging_path = staging.path().to_path_buf();
    remove_empty_leaf_dir(leaf);
    match std::fs::rename(&staging_path, leaf) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            if leaf.exists() && find_verified_obscura().is_ok() {
                Ok(())
            } else {
                Err(format!(
                    "publish staging {} to cache leaf {} failed: {rename_err}; \
                     the leaf was not verified after the failed rename",
                    staging_path.display(),
                    leaf.display()
                ))
            }
        }
    }
}

/// Traversal-safe extraction of exactly the pinned entry set:
/// enclosed names only, every entry a pinned file of pinned size,
/// no duplicates, no extras, nothing missing.
fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let file =
        std::fs::File::open(zip_path).map_err(|e| format!("open {}: {e}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("read {} as zip: {e}", zip_path.display()))?;
    let mut seen: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("zip entry {i} in {}: {e}", zip_path.display()))?;
        let raw_name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
        let enclosed = entry.enclosed_name().ok_or_else(|| {
            format!(
                "zip entry {i} ({raw_name:?}) in {} has an unsafe path",
                zip_path.display()
            )
        })?;
        let name = enclosed.to_string_lossy().into_owned();
        let Some((_, pin_size)) = obscura_pin_for(&name) else {
            return Err(format!(
                "unexpected zip entry {name:?} in {} (not one of the pinned obscura files)",
                zip_path.display()
            ));
        };
        if entry.is_dir() {
            return Err(format!(
                "zip entry {name:?} in {} is a directory, expected a pinned file",
                zip_path.display()
            ));
        }
        if seen.contains(&name) {
            return Err(format!(
                "duplicate zip entry {name:?} in {}",
                zip_path.display()
            ));
        }
        if entry.size() != pin_size {
            return Err(format!(
                "zip entry {name} in {} is {} bytes, pinned size is {pin_size}",
                zip_path.display(),
                entry.size()
            ));
        }
        let out_path = dest.join(&enclosed);
        let mut out = std::fs::File::create(&out_path)
            .map_err(|e| format!("create extracted {}: {e}", out_path.display()))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|e| format!("extract zip entry {name} from {}: {e}", zip_path.display()))?;
        seen.push(name);
    }
    if seen.len() != OBSCURA_PINNED_FILES.len() {
        return Err(format!(
            "zip {} holds {} entries ({seen:?}), expected exactly the {} pinned \
             obscura files",
            zip_path.display(),
            seen.len(),
            OBSCURA_PINNED_FILES.len()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn sha256_hex(data: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let mut out = String::with_capacity(64);
        for b in Sha256::digest(data) {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }

    #[test]
    fn provision_decision_matrix() {
        let base = ProvisionInputs::default();
        // Attach bypass wins over everything, even a corrupt leaf.
        assert_eq!(
            decide(&ProvisionInputs {
                cdp_url_set: true,
                leaf_exists: true,
                ..base
            }),
            ProvisionDecision::Skip
        );
        // Explicit user path: never download over it.
        assert_eq!(
            decide(&ProvisionInputs {
                env_exe_set: true,
                leaf_exists: true,
                ..base
            }),
            ProvisionDecision::Skip
        );
        // Any verified candidate (env/adjacent/cache) is a hit.
        assert_eq!(
            decide(&ProvisionInputs {
                candidate_verified: true,
                ..base
            }),
            ProvisionDecision::Skip
        );
        assert_eq!(
            decide(&ProvisionInputs {
                leaf_verified: true,
                leaf_exists: true,
                ..base
            }),
            ProvisionDecision::Skip
        );
        // Corrupt adjacent exe: skip so the existing find error stands.
        assert_eq!(
            decide(&ProvisionInputs {
                adjacent_exists: true,
                leaf_exists: true,
                ..base
            }),
            ProvisionDecision::Skip
        );
        // Leaf exists but unverified and non-empty: refuse, never overwrite.
        assert_eq!(
            decide(&ProvisionInputs {
                leaf_exists: true,
                ..base
            }),
            ProvisionDecision::RefuseCorrupt
        );
        // Empty leaf dir: removable, then provisioning may publish.
        assert_eq!(
            decide(&ProvisionInputs {
                leaf_exists: true,
                leaf_empty: true,
                ..base
            }),
            ProvisionDecision::Provision
        );
        // True miss: nothing exists anywhere.
        assert_eq!(decide(&base), ProvisionDecision::Provision);
    }

    #[test]
    fn verify_zip_file_rejects_bad_size_and_hash() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("fixture.zip");
        let body = b"fixture-zip-bytes";
        std::fs::write(&path, body).expect("write fixture");
        let sha = sha256_hex(body);
        let size = body.len() as u64;
        verify_zip_file(&path, &sha, size).expect("correct pin must pass");
        let e_size = verify_zip_file(&path, &sha, size + 1).expect_err("size must refuse");
        assert!(e_size.contains("size"), "{e_size}");
        let e_hash = verify_zip_file(&path, &"0".repeat(64), size).expect_err("hash must refuse");
        assert!(e_hash.contains("sha256"), "{e_hash}");
    }

    #[test]
    fn remove_empty_leaf_dir_only_removes_empty_dirs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let empty = dir.path().join("0.2.7-be983b66");
        std::fs::create_dir_all(&empty).expect("empty leaf");
        assert!(remove_empty_leaf_dir(&empty));
        assert!(!empty.exists());
        let nonempty = dir.path().join("leaf-full");
        std::fs::create_dir_all(&nonempty).expect("full leaf");
        std::fs::write(nonempty.join("obscura.exe"), b"x").expect("plant file");
        assert!(!remove_empty_leaf_dir(&nonempty));
        assert!(nonempty.exists());
        let afile = dir.path().join("leaf-file");
        std::fs::write(&afile, b"x").expect("plant leaf file");
        assert!(!remove_empty_leaf_dir(&afile));
        assert!(afile.exists());
    }

    fn write_zip(entries: &[(&str, &[u8])]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("fixture.zip");
        let mut w = zip::ZipWriter::new(std::fs::File::create(&path).expect("zip file"));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            w.start_file(*name, opts).expect("start entry");
            w.write_all(data).expect("entry bytes");
        }
        w.finish().expect("finish zip");
        (dir, path)
    }

    #[test]
    fn extract_zip_rejects_traversal_extras_wrong_size_and_incomplete_sets() {
        let dest = tempfile::tempdir().expect("dest");
        let (_d1, traversal) = write_zip(&[("../evil.exe", b"x")]);
        let e = extract_zip(&traversal, dest.path()).expect_err("traversal must refuse");
        assert!(e.contains("unsafe path"), "{e}");

        let (_d2, extra) = write_zip(&[("evil.exe", b"x")]);
        let e = extract_zip(&extra, dest.path()).expect_err("extra entry must refuse");
        assert!(e.contains("unexpected zip entry"), "{e}");

        let (_d3, wrong_size) = write_zip(&[("vcruntime140_1.dll", b"x")]);
        let e = extract_zip(&wrong_size, dest.path()).expect_err("wrong size must refuse");
        assert!(e.contains("pinned size"), "{e}");

        let full = vec![0u8; 50112];
        let (_d4, incomplete) = write_zip(&[("vcruntime140_1.dll", &full)]);
        let e = extract_zip(&incomplete, dest.path()).expect_err("incomplete set must refuse");
        assert!(e.contains("holds 1 entries"), "{e}");
        assert_eq!(
            std::fs::metadata(dest.path().join("vcruntime140_1.dll"))
                .expect("extracted entry")
                .len(),
            50112
        );
    }

    fn serve_once<F>(respond: F) -> (u16, std::thread::JoinHandle<()>)
    where
        F: FnOnce(&mut std::net::TcpStream) + Send + 'static,
    {
        let ln = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback bind");
        let port = ln.local_addr().expect("addr").port();
        let handle = std::thread::spawn(move || {
            if let Ok((mut s, _)) = ln.accept() {
                let mut buf = [0u8; 8192];
                let _ = s.read(&mut buf);
                respond(&mut s);
            }
        });
        (port, handle)
    }

    #[tokio::test]
    async fn provision_stream_happy_path_hashes_body() {
        let body = b"hello-provision";
        let (port, server) = serve_once(move |s| {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(body);
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("out.zip");
        let (size, sha) = crate::fetch::http_get_to_file(
            &format!("http://127.0.0.1:{port}/x.zip"),
            &dest,
            1 << 20,
            Duration::from_secs(10),
            Duration::from_secs(5),
        )
        .await
        .expect("stream ok");
        server.join().expect("server");
        assert_eq!(size, body.len() as u64);
        assert_eq!(sha, sha256_hex(body));
        assert_eq!(std::fs::read(&dest).expect("dest bytes"), body);
    }

    #[tokio::test]
    async fn provision_stream_aborts_over_cap() {
        let (port, server) = serve_once(move |s| {
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            );
            let _ = s.write_all(b"2001\r\n");
            let _ = s.write_all(&vec![b'x'; 8192]);
            let _ = s.write_all(b"0\r\n\r\n");
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let dest = dir.path().join("out.zip");
        let err = crate::fetch::http_get_to_file(
            &format!("http://127.0.0.1:{port}/x.zip"),
            &dest,
            1024,
            Duration::from_secs(10),
            Duration::from_secs(5),
        )
        .await
        .expect_err("oversize stream must abort");
        server.join().expect("server");
        assert!(err.contains("exceeds"), "{err}");
    }
}
