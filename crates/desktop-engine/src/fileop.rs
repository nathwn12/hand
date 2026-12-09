use serde_json::{Map, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use windows::core::{implement, GUID, PCWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
    SHCreateItemFromParsingName, FILEOPERATION_FLAGS, FOF_ALLOWUNDO,
};

pub const FILE_COPY: &str = "file_copy";
pub const FILE_MOVE: &str = "file_move";
pub const FILE_RENAME: &str = "file_rename";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePlan {
    pub verb: &'static str,
    pub sources: Vec<String>,
    pub destination: String,
    pub allow_undo: bool,
}

pub fn validate_path(raw: &str) -> Result<String, String> {
    let p = Path::new(raw);
    let b = raw.as_bytes();
    let drive = b.len() > 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/');
    let qualified = raw.starts_with("\\\\") || drive;
    if raw.is_empty() || !p.is_absolute() || !qualified {
        return Err(format!(
            "error: bad_path: {raw:?} is not a fully-qualified Windows path; next_action: pass an absolute drive path (C:\\dir\\file) or a UNC path (\\\\host\\share\\file). Nothing was copied, moved or renamed."
        ));
    }
    Ok(raw.to_string())
}

fn path_array(v: &Value, field: &str) -> Result<Vec<String>, String> {
    match v {
        Value::String(s) => Ok(vec![validate_path(s)?]),
        Value::Array(a) if !a.is_empty() => a
            .iter()
            .map(|x| match x {
                Value::String(s) => validate_path(s),
                _ => Err(format!(
                    "error: bad_path: {field}[] must hold path strings. Nothing was copied, moved or renamed."
                )),
            })
            .collect(),
        _ => Err(format!(
            "error: bad_path: {field} must be a fully-qualified path string or a non-empty array of them. Nothing was copied, moved or renamed."
        )),
    }
}

fn validate_target_shape(destination: &str, verb: &str) -> Result<(), String> {
    let folder_shaped = destination.ends_with('\\') || destination.ends_with('/');
    let has_file_name = Path::new(destination)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| !s.is_empty());
    if folder_shaped || !has_file_name {
        return Err(format!(
            "error: bad_path: {verb} to {destination:?} is not a target file path; to must be a fully-qualified target file path (for example C:\\dir\\b.txt), never a folder or a trailing-separator path. Nothing was copied, moved or renamed."
        ));
    }
    Ok(())
}

pub fn plan(verb: &str, ad: &Map<String, Value>) -> Result<FilePlan, String> {
    let v = match verb {
        FILE_COPY => FILE_COPY,
        FILE_MOVE => FILE_MOVE,
        FILE_RENAME => FILE_RENAME,
        _ => {
            return Err(format!(
                "error: no_delete_verb: {verb:?} is not a file verb; only file_copy, file_move and file_rename exist. Nothing was copied, moved or renamed."
            ))
        }
    };
    let sources = match ad.get("from") {
        Some(x) => path_array(x, "from")?,
        None => {
            return Err(
                "error: bad_path: from is required. Nothing was copied, moved or renamed."
                    .to_string(),
            )
        }
    };
    let destination = match ad.get("to") {
        Some(Value::String(s)) => validate_path(s)?,
        _ => {
            return Err("error: bad_path: to must be a fully-qualified path string. Nothing was copied, moved or renamed.".to_string())
        }
    };
    let allow_undo = match ad.get("allow_undo") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(
            "error: bad_args: allow_undo must be a boolean. Nothing was copied, moved or renamed."
                .to_string(),
        ),
    };
    if v == FILE_RENAME && allow_undo {
        return Err(
            "error: bad_args: file_rename has no allow_undo; allow_undo applies to file_copy and file_move only. Nothing was renamed."
                .to_string(),
        );
    }
    if sources.len() != 1 {
        return Err(format!(
            "error: bad_path: {v} takes exactly one from path; to is a fully-qualified target file path for a single file, not a folder for many files. Nothing was copied, moved or renamed."
        ));
    }
    validate_target_shape(&destination, v)?;
    let dst = Path::new(&destination);
    if dst.is_dir() {
        return Err(format!(
            "error: bad_path: {v} to {destination:?} is a folder; to must be a fully-qualified target file path (for example C:\\dir\\b.txt) in an existing folder. Nothing was copied, moved or renamed."
        ));
    }
    if dst.exists() {
        return Err(format!(
            "error: destination_exists: {destination:?} already exists; {v} does not overwrite. Nothing was copied, moved or renamed."
        ));
    }
    if v == FILE_RENAME {
        let src = Path::new(&sources[0]);
        if src.parent() != dst.parent() {
            return Err("error: bad_path: file_rename to must stay in the source directory; use file_move across directories. Nothing was renamed.".to_string());
        }
    }
    Ok(FilePlan {
        verb: v,
        sources,
        destination,
        allow_undo,
    })
}

pub fn destination_folder_path(plan: &FilePlan) -> Option<&str> {
    if plan.verb == FILE_RENAME {
        return None;
    }
    Path::new(&plan.destination)
        .parent()
        .and_then(|p| p.to_str())
        .filter(|s| !s.is_empty())
}

pub fn destination_file_name(plan: &FilePlan) -> Option<&str> {
    if plan.verb == FILE_RENAME {
        return None;
    }
    Path::new(&plan.destination)
        .file_name()
        .and_then(|s| s.to_str())
}

pub fn destination_item_path(plan: &FilePlan) -> Option<&str> {
    destination_folder_path(plan)
}

pub fn rename_new_name(plan: &FilePlan) -> Option<&str> {
    if plan.verb != FILE_RENAME {
        return None;
    }
    Some(
        Path::new(&plan.destination)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&plan.destination),
    )
}

#[derive(Default)]
struct SinkStats {
    started: u32,
    finished: u32,
    progress: u32,
    errors: Vec<String>,
}

#[implement(IFileOperationProgressSink)]
struct Sink(Arc<Mutex<SinkStats>>);

impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> windows::core::Result<()> {
        self.0.lock().unwrap().started += 1;
        Ok(())
    }
    fn FinishOperations(&self, hrresult: windows::core::HRESULT) -> windows::core::Result<()> {
        let mut s = self.0.lock().unwrap();
        s.finished += 1;
        if hrresult.0 < 0 {
            s.errors.push(format!("finish:0x{:08X}", hrresult.0 as u32));
        }
        Ok(())
    }
    fn PreRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
        hrrename: windows::core::HRESULT,
        _psinewlycreated: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        if hrrename.0 < 0 {
            self.0
                .lock()
                .unwrap()
                .errors
                .push(format!("rename:0x{:08X}", hrrename.0 as u32));
        }
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
        hrmove: windows::core::HRESULT,
        _psinewlycreated: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        if hrmove.0 < 0 {
            self.0
                .lock()
                .unwrap()
                .errors
                .push(format!("move:0x{:08X}", hrmove.0 as u32));
        }
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
        hrcopy: windows::core::HRESULT,
        _psinewlycreated: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        if hrcopy.0 < 0 {
            self.0
                .lock()
                .unwrap()
                .errors
                .push(format!("copy:0x{:08X}", hrcopy.0 as u32));
        }
        Ok(())
    }
    fn PreDeleteItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        hrdelete: windows::core::HRESULT,
        _psinewlycreated: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        if hrdelete.0 < 0 {
            self.0
                .lock()
                .unwrap()
                .errors
                .push(format!("delete:0x{:08X}", hrdelete.0 as u32));
        }
        Ok(())
    }
    fn PreNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
        _psztemplatename: &PCWSTR,
        _dwfileattributes: u32,
        hrnew: windows::core::HRESULT,
        _psinewitem: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        if hrnew.0 < 0 {
            self.0
                .lock()
                .unwrap()
                .errors
                .push(format!("new:0x{:08X}", hrnew.0 as u32));
        }
        Ok(())
    }
    fn UpdateProgress(&self, iworktotal: u32, iworksofar: u32) -> windows::core::Result<()> {
        let mut s = self.0.lock().unwrap();
        s.progress += 1;
        let _ = (iworktotal, iworksofar);
        Ok(())
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

unsafe fn item_of(path: &str) -> windows::core::Result<IShellItem> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }
}

unsafe fn wide_of(path: &str) -> Vec<u16> {
    path.encode_utf16().chain(std::iter::once(0)).collect()
}

fn verify_destination(plan: &FilePlan) -> Result<(), String> {
    let destination = Path::new(&plan.destination);
    let source = Path::new(&plan.sources[0]);
    let verified = match plan.verb {
        FILE_COPY => destination.is_file() && source.exists(),
        FILE_MOVE | FILE_RENAME => destination.exists() && !source.exists(),
        _ => false,
    };
    if !verified {
        return Err(format!(
            "error: file_operation_failed: {} destination {:?} was not verified on disk after the operation.",
            plan.verb, plan.destination
        ));
    }
    Ok(())
}

pub fn execute(plan: &FilePlan) -> Result<Map<String, Value>, String> {
    validate_target_shape(&plan.destination, plan.verb)?;
    let destination = Path::new(&plan.destination);
    if destination.is_dir() {
        return Err(format!(
            "error: bad_path: {} to {:?} is a folder; to must be a fully-qualified target file path (for example C:\\dir\\b.txt) in an existing folder. Nothing was copied, moved or renamed.",
            plan.verb, plan.destination
        ));
    }
    if destination.exists() {
        return Err(format!(
            "error: destination_exists: {:?} already exists; {} does not overwrite. Nothing was copied, moved or renamed.",
            plan.destination, plan.verb
        ));
    }
    if plan.verb != FILE_RENAME {
        let folder = destination.parent().and_then(|p| p.to_str()).unwrap_or("");
        if !Path::new(folder).is_dir() {
            return Err(format!(
                "error: bad_path: {} destination folder {folder:?} does not exist or is not a folder; to must be a fully-qualified target file path in an existing folder. Nothing was copied, moved or renamed.",
                plan.verb
            ));
        }
    }
    for source in &plan.sources {
        if !Path::new(source).exists() {
            return Err(format!(
                "error: bad_path: {} source {source:?} does not exist. Nothing was copied, moved or renamed.",
                plan.verb
            ));
        }
    }
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let op: IFileOperation = unsafe {
        CoCreateInstance(
            &GUID::from_u128(0x3AD05575_8857_4850_9277_11B85BDB8E09),
            None,
            CLSCTX_ALL,
        )
    }
    .map_err(|e| format!("error: file_operation_unavailable: {e}"))?;
    let stats = Arc::new(Mutex::new(SinkStats::default()));
    let sink_impl = Sink(Arc::clone(&stats));
    let sink: IFileOperationProgressSink = sink_impl.into();
    let flags = if plan.allow_undo {
        FOF_ALLOWUNDO
    } else {
        FILEOPERATION_FLAGS(0)
    };
    unsafe {
        op.SetOperationFlags(flags)
            .map_err(|e| format!("error: file_operation_failed: SetOperationFlags: {e}"))?;
        let cookie = op
            .Advise(&sink)
            .map_err(|e| format!("error: file_operation_failed: Advise: {e}"))?;
        let result = (|| -> windows::core::Result<()> {
            let dst = match destination_folder_path(plan) {
                Some(p) => Some(item_of(p)?),
                None => None,
            };
            for src in &plan.sources {
                let item = item_of(src)?;
                match plan.verb {
                    FILE_COPY => {
                        let new_name = wide_of(destination_file_name(plan).unwrap());
                        op.CopyItem(
                            &item,
                            dst.as_ref().unwrap(),
                            PCWSTR(new_name.as_ptr()),
                            None::<&IFileOperationProgressSink>,
                        )?;
                    }
                    FILE_MOVE => {
                        let new_name = wide_of(destination_file_name(plan).unwrap());
                        op.MoveItem(
                            &item,
                            dst.as_ref().unwrap(),
                            PCWSTR(new_name.as_ptr()),
                            None::<&IFileOperationProgressSink>,
                        )?;
                    }
                    FILE_RENAME => {
                        let just_name = rename_new_name(plan).unwrap_or(&plan.destination);
                        let name = wide_of(just_name);
                        op.RenameItem(
                            &item,
                            PCWSTR(name.as_ptr()),
                            None::<&IFileOperationProgressSink>,
                        )?;
                    }
                    _ => unreachable!("plan() only returns the three file verbs"),
                }
            }
            op.PerformOperations()
        })();
        let _ = op.Unadvise(cookie);
        result.map_err(|e| format!("error: file_operation_failed: {e}"))?;
        let aborted = op
            .GetAnyOperationsAborted()
            .map(|v| v.as_bool())
            .unwrap_or(false);
        if aborted {
            return Err(format!(
                "error: file_operation_failed: {} was aborted before completion; destination {:?} was not verified on disk.",
                plan.verb, plan.destination
            ));
        }
        {
            let locked = stats.lock().unwrap();
            if !locked.errors.is_empty() {
                let detail = locked.errors.join(", ");
                return Err(format!(
                    "error: file_operation_failed: {} reported errors ({detail}); destination {:?} was not verified on disk.",
                    plan.verb, plan.destination
                ));
            }
        }
        verify_destination(plan)?;
        let stats = stats.lock().unwrap();
        let mut out = Map::new();
        out.insert("verb".to_string(), Value::from(plan.verb));
        out.insert("items".to_string(), Value::from(plan.sources.len() as i64));
        out.insert("allow_undo".to_string(), Value::from(plan.allow_undo));
        out.insert("started".to_string(), Value::from(stats.started as i64));
        out.insert("finished".to_string(), Value::from(stats.finished as i64));
        out.insert("progress".to_string(), Value::from(stats.progress as i64));
        out.insert("aborted".to_string(), Value::from(aborted));
        out.insert(
            "sink_errors".to_string(),
            Value::from(
                stats
                    .errors
                    .iter()
                    .map(|s| Value::from(s.clone()))
                    .collect::<Vec<_>>(),
            ),
        );
        drop(stats);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn relative_and_device_paths_are_refused_before_any_operation() {
        for bad in ["file.txt", ".\\file.txt", "C:file.txt", "\\\\host\\"] {
            let err = validate_path(bad).expect_err("relative path must be refused");
            assert!(err.contains("bad_path"), "typed refusal, got: {err}");
        }
    }

    #[test]
    fn fully_qualified_drive_and_unc_paths_are_accepted() {
        assert_eq!(validate_path("C:\\tmp\\a.txt").unwrap(), "C:\\tmp\\a.txt");
        assert_eq!(
            validate_path("\\\\host\\share\\a.txt").unwrap(),
            "\\\\host\\share\\a.txt"
        );
    }

    #[test]
    fn no_delete_verb_exists() {
        let err = plan("file_delete", &act(&[("from", Value::from("C:\\a"))])).unwrap_err();
        assert!(err.contains("no_delete_verb"), "got: {err}");
    }

    #[test]
    fn plan_requires_both_qualified_endpoints_and_one_source() {
        let ad = act(&[
            ("from", Value::from("C:\\a.txt")),
            ("to", Value::from("C:\\dst\\b.txt")),
        ]);
        let p = plan(FILE_COPY, &ad).unwrap();
        assert_eq!(p.verb, FILE_COPY);
        assert_eq!(p.sources, ["C:\\a.txt"]);
        assert_eq!(p.destination, "C:\\dst\\b.txt");
        assert!(!p.allow_undo);
        let ad = act(&[
            ("from", serde_json::json!(["C:\\a.txt", "C:\\b.txt"])),
            ("to", Value::from("C:\\dst\\c.txt")),
        ]);
        let err = plan(FILE_COPY, &ad).unwrap_err();
        assert!(err.contains("bad_path"), "got: {err}");
        assert!(err.contains("target file path"), "got: {err}");
        let err = plan(FILE_MOVE, &ad).unwrap_err();
        assert!(err.contains("bad_path"), "got: {err}");
    }

    #[test]
    fn copy_and_move_plan_resolve_destination_folder_and_file_name() {
        let ad = act(&[
            ("from", Value::from("C:\\dir\\a.txt")),
            ("to", Value::from("D:\\other\\b.txt")),
        ]);
        let p = plan(FILE_COPY, &ad).unwrap();
        assert_eq!(destination_folder_path(&p), Some("D:\\other"));
        assert_eq!(destination_item_path(&p), Some("D:\\other"));
        assert_eq!(destination_file_name(&p), Some("b.txt"));
        let p = plan(FILE_MOVE, &ad).unwrap();
        assert_eq!(destination_folder_path(&p), Some("D:\\other"));
        assert_eq!(destination_file_name(&p), Some("b.txt"));
    }

    #[test]
    fn folder_shaped_and_malformed_to_are_refused_naming_target_file_path() {
        for bad in ["C:\\dir\\", "C:\\dir/", "C:\\", "D:\\dst\\"] {
            let ad = act(&[("from", Value::from("C:\\a.txt")), ("to", Value::from(bad))]);
            for verb in [FILE_COPY, FILE_MOVE, FILE_RENAME] {
                let err = plan(verb, &ad).unwrap_err();
                assert!(err.contains("bad_path"), "{verb} {bad} got: {err}");
                assert!(err.contains("target file path"), "got: {err}");
            }
        }
        let root = temp_root();
        let dst_dir = root.join("dst");
        std::fs::create_dir_all(&dst_dir).unwrap();
        let ad = act(&[
            ("from", Value::from("C:\\a.txt")),
            ("to", Value::from(dst_dir.to_string_lossy().to_string())),
        ]);
        for verb in [FILE_COPY, FILE_MOVE] {
            let err = plan(verb, &ad).unwrap_err();
            assert!(
                err.contains("bad_path"),
                "{verb} existing folder got: {err}"
            );
            assert!(err.contains("target file path"), "got: {err}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copy_and_move_onto_existing_file_are_refused_and_untouched() {
        let root = temp_root();
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(&a, b"source").unwrap();
        std::fs::write(&b, b"existing").unwrap();
        for verb in [FILE_COPY, FILE_MOVE] {
            let ad = act(&[
                ("from", Value::from(a.to_string_lossy().to_string())),
                ("to", Value::from(b.to_string_lossy().to_string())),
            ]);
            let err = plan(verb, &ad).unwrap_err();
            assert!(err.contains("destination_exists"), "{verb} got: {err}");
            assert_eq!(std::fs::read_to_string(&a).unwrap(), "source");
            assert_eq!(std::fs::read_to_string(&b).unwrap(), "existing");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_stays_in_one_directory() {
        let ad = act(&[
            ("from", Value::from("C:\\dir\\a.txt")),
            ("to", Value::from("D:\\dir\\b.txt")),
        ]);
        let err = plan(FILE_RENAME, &ad).unwrap_err();
        assert!(
            err.contains("bad_path"),
            "cross-directory rename must refuse, got: {err}"
        );
    }

    fn temp_root() -> std::path::PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir()
            .join("opencode")
            .join(format!("fileop-{}-{n}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&base).expect("temp dir");
        base
    }

    #[test]
    fn fileop_copy_and_move_round_trip_via_ifileoperation() {
        let root = temp_root();
        let src = root.join("src.txt");
        let dst_dir = root.join("dst");
        std::fs::create_dir_all(&dst_dir).unwrap();
        std::fs::write(&src, b"hello").unwrap();
        let copied = dst_dir.join("copied.txt");
        let ad: Map<String, Value> = [
            (
                "from".to_string(),
                Value::from(src.to_string_lossy().to_string()),
            ),
            (
                "to".to_string(),
                Value::from(copied.to_string_lossy().to_string()),
            ),
            ("allow_undo".to_string(), Value::from(true)),
        ]
        .into_iter()
        .collect();
        let copy_plan = plan(FILE_COPY, &ad).expect("plan");
        assert!(copy_plan.allow_undo);
        let result = execute(&copy_plan).expect("copy");
        assert_eq!(result["verb"], FILE_COPY);
        assert_eq!(result["items"], 1);
        assert!(
            copied.exists(),
            "dst/copied.txt must exist after copy: {copied:?}"
        );
        assert_eq!(std::fs::read_to_string(&copied).unwrap(), "hello");
        assert!(src.exists(), "source must still exist after copy");
        assert_eq!(std::fs::read_to_string(&src).unwrap(), "hello");
        let moved = dst_dir.join("moved.txt");
        let ad: Map<String, Value> = [
            (
                "from".to_string(),
                Value::from(copied.to_string_lossy().to_string()),
            ),
            (
                "to".to_string(),
                Value::from(moved.to_string_lossy().to_string()),
            ),
        ]
        .into_iter()
        .collect();
        let move_plan = plan(FILE_MOVE, &ad).expect("move plan");
        let result = execute(&move_plan).expect("move");
        assert_eq!(result["verb"], FILE_MOVE);
        assert!(!copied.exists(), "copied.txt must be gone after move");
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "hello");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fileop_rename_stays_in_one_directory_via_ifileoperation() {
        let root = temp_root();
        std::fs::create_dir_all(&root).unwrap();
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(&a, b"rename me").unwrap();
        let ad: Map<String, Value> = [
            (
                "from".to_string(),
                Value::from(a.to_string_lossy().to_string()),
            ),
            (
                "to".to_string(),
                Value::from(b.to_string_lossy().to_string()),
            ),
        ]
        .into_iter()
        .collect();
        let plan = plan(FILE_RENAME, &ad).expect("plan");
        let result = execute(&plan).expect("rename");
        assert_eq!(result["verb"], FILE_RENAME);
        assert!(!a.exists(), "a.txt must be gone after rename");
        assert!(b.exists(), "b.txt must exist after rename");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "rename me");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_plan_needs_no_destination_item_and_passes_only_new_name() {
        let ad = act(&[
            ("from", Value::from("C:\\dir\\a.txt")),
            ("to", Value::from("C:\\dir\\b.txt")),
        ]);
        let p = plan(FILE_RENAME, &ad).unwrap();
        assert_eq!(destination_item_path(&p), None);
        assert_eq!(destination_folder_path(&p), None);
        assert_eq!(destination_file_name(&p), None);
        assert_eq!(rename_new_name(&p), Some("b.txt"));
        let ad = act(&[
            ("from", Value::from("C:\\a.txt")),
            ("to", Value::from("D:\\dst\\b.txt")),
        ]);
        let p = plan(FILE_COPY, &ad).unwrap();
        assert_eq!(destination_item_path(&p), Some("D:\\dst"));
        assert_eq!(destination_file_name(&p), Some("b.txt"));
        assert_eq!(rename_new_name(&p), None);
        let p = plan(FILE_MOVE, &ad).unwrap();
        assert_eq!(destination_item_path(&p), Some("D:\\dst"));
        assert_eq!(rename_new_name(&p), None);
    }

    #[test]
    fn rename_onto_existing_destination_is_refused_and_untouched() {
        let root = temp_root();
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(&a, b"source").unwrap();
        std::fs::write(&b, b"existing").unwrap();
        let ad = act(&[
            ("from", Value::from(a.to_string_lossy().to_string())),
            ("to", Value::from(b.to_string_lossy().to_string())),
        ]);
        let err = plan(FILE_RENAME, &ad).unwrap_err();
        assert!(err.contains("destination_exists"), "got: {err}");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "source");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "existing");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_with_allow_undo_is_refused_typed() {
        let ad = act(&[
            ("from", Value::from("C:\\dir\\a.txt")),
            ("to", Value::from("C:\\dir\\b.txt")),
            ("allow_undo", Value::from(true)),
        ]);
        let err = plan(FILE_RENAME, &ad).unwrap_err();
        assert!(err.contains("bad_args"), "got: {err}");
        assert!(err.contains("file_rename has no allow_undo"), "got: {err}");
        let ad2 = act(&[
            ("from", Value::from("C:\\dir\\a.txt")),
            ("to", Value::from("C:\\dir\\b.txt")),
            ("allow_undo", Value::from(false)),
        ]);
        assert!(plan(FILE_RENAME, &ad2).is_ok());
    }

    #[test]
    fn undo_flag_is_explicit_in_the_plan() {
        let ad = act(&[
            ("from", Value::from("C:\\a.txt")),
            ("to", Value::from("C:\\dst\\b.txt")),
            ("allow_undo", Value::from(true)),
        ]);
        assert!(plan(FILE_MOVE, &ad).unwrap().allow_undo);
    }
}
