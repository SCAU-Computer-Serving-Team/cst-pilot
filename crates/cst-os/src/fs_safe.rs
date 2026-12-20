use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use uuid::Uuid;

const RETRY_DELAYS_MS: [u64; 5] = [10, 20, 45, 100, 200];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageErrorKind {
    StorageFull,
    StorageUnavailable,
}

#[derive(Debug, Clone)]
pub struct StorageError {
    pub kind: StorageErrorKind,
    pub message: String,
}

impl StorageError {
    pub fn code(&self) -> &'static str {
        match self.kind {
            StorageErrorKind::StorageFull => "storage_full",
            StorageErrorKind::StorageUnavailable => "storage_unavailable",
        }
    }

    pub fn status_code(&self) -> u16 {
        match self.kind {
            StorageErrorKind::StorageFull => 507,
            StorageErrorKind::StorageUnavailable => 500,
        }
    }

    pub fn from_io(err: &io::Error, context: &str) -> Self {
        if is_storage_full_io(err) {
            Self {
                kind: StorageErrorKind::StorageFull,
                message: format!("{context}：存储空间不足，输入或配置未被接受。"),
            }
        } else {
            Self {
                kind: StorageErrorKind::StorageUnavailable,
                message: format!("{context}：存储介质不可写或访问受拒。"),
            }
        }
    }
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StorageError {}

pub fn is_storage_full_io(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::StorageFull {
        return true;
    }
    matches!(err.raw_os_error(), Some(28 | 39 | 112))
}

pub fn is_transient_replace_error(err: &io::Error) -> bool {
    if is_storage_full_io(err) {
        return false;
    }
    if matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::WouldBlock
    ) {
        return true;
    }
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

/// Synchronously write `bytes` to a sibling temp file, `sync_all()`, and atomically rename
/// over `target`, retrying transient Windows sharing/permission locks up to 5 times (<= 375ms).
pub fn atomic_write_bytes_sync(
    target: &Path,
    bytes: &[u8],
    context: &str,
) -> Result<(), StorageError> {
    let parent = target.parent().ok_or_else(|| StorageError {
        kind: StorageErrorKind::StorageUnavailable,
        message: format!("{context}：目标路径缺少父目录。"),
    })?;
    fs::create_dir_all(parent).map_err(|e| StorageError::from_io(&e, context))?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", Uuid::new_v4()));

    let write_res = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(StorageError::from_io(&err, context));
    }

    let mut last_err = None;
    for (attempt, delay_ms) in RETRY_DELAYS_MS.iter().copied().enumerate() {
        match fs::rename(&tmp_path, target) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let retryable = is_transient_replace_error(&err);
                last_err = Some(err);
                if !retryable {
                    break;
                }
                std::thread::sleep(Duration::from_millis(delay_ms));
                if attempt + 1 == RETRY_DELAYS_MS.len() {
                    if let Err(final_err) = fs::rename(&tmp_path, target) {
                        last_err = Some(final_err);
                    } else {
                        return Ok(());
                    }
                }
            }
        }
    }

    let _ = fs::remove_file(&tmp_path);
    let err = last_err.unwrap_or_else(|| io::Error::other("atomic rename failed"));
    Err(StorageError::from_io(&err, context))
}

pub fn atomic_write_json_sync<T: Serialize>(
    target: &Path,
    value: &T,
    context: &str,
) -> Result<(), StorageError> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|_| StorageError {
        kind: StorageErrorKind::StorageUnavailable,
        message: format!("{context}：JSON 序列化失败。"),
    })?;
    bytes.push(b'\n');
    atomic_write_bytes_sync(target, &bytes, context)
}

/// Anchored, reparse-point-safe, hardlink-rejecting storage within a canonical kit root.
#[derive(Clone)]
pub struct Storage {
    pub root: PathBuf,
}

impl Storage {
    pub fn new(root: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|_| "工具包目录无法读取。")?;
        if !root.is_dir() {
            return Err("工具包根路径必须是目录。".into());
        }
        Ok(Self { root })
    }

    /// Inspect each component, including existing in-kit links; never create through a link.
    pub fn directory(&self, relative: &Path, create: bool) -> Result<PathBuf, String> {
        let mut path = self.root.clone();
        for part in relative.components() {
            let Component::Normal(part) = part else {
                return Err("交付目录路径无效。".into());
            };
            path.push(part);
            if create {
                match fs::create_dir(&path) {
                    Ok(()) => (),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(e) => return Err(io_error("创建交付目录", e)),
                }
            }
            let meta = fs::symlink_metadata(&path).map_err(|e| io_error("检查交付目录", e))?;
            if is_reparse_or_symlink(&meta) || !meta.is_dir() {
                return Err("交付目录包含链接、重解析点或非目录路径。".into());
            }
            if path.canonicalize().map_err(|_| "交付目录无法解析。")? != path {
                return Err("交付目录真实路径发生变化。".into());
            }
        }
        Ok(path)
    }

    /// Keep every ancestor open without delete sharing on Windows. This prevents
    /// junction/ancestor renames between validation and the atomic file commit.
    pub fn pin_directory(&self, relative: &Path, create: bool) -> Result<DirectoryLease, String> {
        let mut handles = Vec::new();
        handles.push(pin(&self.root)?);
        let mut partial = PathBuf::new();
        for component in relative.components() {
            let Component::Normal(part) = component else {
                return Err("交付目录路径无效。".into());
            };
            partial.push(part);
            let fallback = self.root.join(&partial);
            let parent_f = handles.last().expect("root handle present");
            let (child_f, _) = pin_child_directory_handle(parent_f, &fallback, part, create)?;
            handles.push(child_f);
        }
        Ok(DirectoryLease { _handles: handles })
    }

    pub fn pin_directory_from_lease(
        &self,
        root_lease: &DirectoryLease,
        relative: &Path,
        create: bool,
    ) -> Result<DirectoryLease, String> {
        let root_f = root_lease
            ._handles
            .last()
            .ok_or("缺少目标根目录锁定句柄。")?
            .try_clone()
            .map_err(|e| io_error("复制根目录租约句柄", e))?;
        let mut handles = vec![root_f];
        let mut partial = PathBuf::new();
        for component in relative.components() {
            let Component::Normal(part) = component else {
                return Err("交付目录路径无效。".into());
            };
            partial.push(part);
            let fallback = self.root.join(&partial);
            let parent_f = handles.last().expect("root handle present");
            let (child_f, _) = pin_child_directory_handle(parent_f, &fallback, part, create)?;
            handles.push(child_f);
        }
        Ok(DirectoryLease { _handles: handles })
    }

    pub fn check_parent(&self, file: &Path) -> Result<(), String> {
        let relative = file
            .parent()
            .and_then(|p| p.strip_prefix(&self.root).ok())
            .ok_or("交付路径超出工具包。")?;
        self.directory(relative, false).map(|_| ())
    }

    pub fn read(&self, file: &Path) -> Result<Option<Vec<u8>>, String> {
        self.read_limited(file, 256 * 1024)
    }

    pub fn open_read(&self, file: &Path) -> Result<Option<File>, String> {
        self.check_parent(file)?;
        if !check_file(file)? {
            return Ok(None);
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1);
        }
        let opened = options
            .open(file)
            .map_err(|e| io_error("读取交付文件", e))?;
        validate_open(&opened, file)?;
        Ok(Some(opened))
    }

    pub fn read_limited(&self, file: &Path, limit: usize) -> Result<Option<Vec<u8>>, String> {
        let Some(opened) = self.open_read(file)? else {
            return Ok(None);
        };
        let too_large = || {
            if limit == 256 * 1024 {
                "方案或清单文件超过 256 KiB，请检查文件。".to_owned()
            } else {
                format!("文件超过大小上限（{limit} 字节），请检查文件。")
            }
        };
        if opened
            .metadata()
            .map_err(|e| io_error("读取文件信息", e))?
            .len()
            > limit as u64
        {
            return Err(too_large());
        }
        let mut bytes = Vec::new();
        opened
            .take((limit as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| io_error("读取交付文件", e))?;
        if bytes.len() > limit {
            return Err(too_large());
        }
        self.check_parent(file)?;
        Ok(Some(bytes))
    }

    /// Reads the bundled prompt, falling back only when the canonical file is absent.
    pub fn read_system_prompt(&self) -> Result<(PathBuf, String), String> {
        let _prompts = self.pin_directory(Path::new("app/prompts"), false)?;
        for relative in [
            crate::layout::SYSTEM_PROMPT_REL_PATH,
            crate::layout::LEGACY_SYSTEM_PROMPT_REL_PATH,
        ] {
            let path = self.root.join(relative);
            if let Some(bytes) = self.read_limited(&path, 4 * 1024 * 1024)? {
                let mut text = String::from_utf8(bytes)
                    .map_err(|_| "工具包系统提示词不是有效的 UTF-8 文件。")?;
                if text.starts_with('\u{FEFF}') {
                    text.drain(..'\u{FEFF}'.len_utf8());
                }
                return Ok((path, text));
            }
        }
        Err("工具包缺少资源：app/prompts/AGENTS.md。".into())
    }

    pub fn atomic_checked(
        &self,
        file: &Path,
        bytes: &[u8],
        replace: bool,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        if is_cancelled() {
            return Err("命令交付已取消。".into());
        }
        self.check_parent(file)?;
        if check_file(file)? && !replace {
            return Err("目标文件已存在，请核对后重试。".into());
        }
        let temporary = file.with_file_name(format!(".{}.tmp", Uuid::new_v4()));
        let cleanup = Temporary(temporary.clone());
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| io_error("创建交付临时文件", e))?;
        output
            .write_all(bytes)
            .and_then(|_| output.sync_all())
            .map_err(|e| io_error("同步交付临时文件", e))?;
        validate_open(&output, &temporary)?;
        drop(output);
        if is_cancelled() {
            return Err("命令交付已取消。".into());
        }
        self.check_parent(file)?;
        check_file(file)?;
        rename_file(&temporary, file, replace).map_err(|e| io_error("原子保存交付文件", e))?;
        sync_directory(file.parent().ok_or("文件缺少目录。")?)?;
        drop(cleanup);
        Ok(())
    }
}

pub struct DirectoryLease {
    _handles: Vec<File>,
}

impl DirectoryLease {
    pub fn from_handles(handles: Vec<File>) -> Self {
        Self { _handles: handles }
    }

    pub fn leaf_handle(&self) -> Option<&File> {
        self._handles.last()
    }

    pub fn clone_leaf_handle(&self) -> Result<File, String> {
        let leaf = self
            ._handles
            .last()
            .ok_or_else(|| "目录租约缺少叶节点句柄。".to_owned())?;
        leaf.try_clone()
            .map_err(|e| io_error("复制目录租约句柄", e))
    }

    pub fn leaf_same_handle(&self, other: &Path) -> Result<bool, String> {
        let Some(leaf) = self._handles.last() else {
            return Ok(false);
        };
        let leaf_h = same_file::Handle::from_file(
            leaf.try_clone()
                .map_err(|e| io_error("复制目录租约句柄", e))?,
        )
        .map_err(|e| io_error("读取目录租约身份", e))?;
        let other_h =
            same_file::Handle::from_path(other).map_err(|e| io_error("核对目标目录身份", e))?;
        Ok(leaf_h == other_h)
    }

    pub fn create_new_file(
        &self,
        fallback_dir: &Path,
        file_name: &std::ffi::OsStr,
    ) -> Result<File, String> {
        check_child_name(file_name).map_err(|e| e.to_string())?;
        #[cfg(target_os = "linux")]
        let target = if let Some(leaf) = self._handles.last() {
            use std::os::unix::io::AsRawFd;
            PathBuf::from(format!("/proc/self/fd/{}", leaf.as_raw_fd())).join(file_name)
        } else {
            fallback_dir.join(file_name)
        };
        #[cfg(not(target_os = "linux"))]
        let target = fallback_dir.join(file_name);

        OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&target)
            .map_err(|e| io_error("在锁定目录创建新文件", e))
    }
}

fn pin(path: &Path) -> Result<File, String> {
    let lmeta = fs::symlink_metadata(path).map_err(|e| io_error("检查交付目录链接状态", e))?;
    if is_reparse_or_symlink(&lmeta) || !lmeta.is_dir() {
        return Err("交付目录包含链接或重解析点。".into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Request `FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES` (`0x0081`) with `share_mode(3)`
        // (`FILE_SHARE_READ | FILE_SHARE_WRITE`, omitting `FILE_SHARE_DELETE`) so Windows NTFS
        // `IoCheckShareAccess` enforces `ReadAccess` share tracking and denies rename/delete!
        options
            .access_mode(0x0001 | 0x0080)
            .share_mode(3)
            .custom_flags(0x0200_0000 | 0x0020_0000);
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_DIRECTORY (0o200_000) | O_NOFOLLOW (0o400_000) | O_NONBLOCK (0o004_000)
        options.custom_flags(0o200_000 | 0o400_000 | 0o004_000);
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_DIRECTORY (0o040_000) | O_NOFOLLOW (0o100_000) | 0o004_000
        options.custom_flags(0o040_000 | 0o100_000 | 0o004_000);
    }
    let file = options
        .open(path)
        .map_err(|e| io_error("锁定交付目录路径", e))?;
    let meta = file
        .metadata()
        .map_err(|e| io_error("读取交付目录身份", e))?;
    if is_reparse_or_symlink(&meta) || !meta.is_dir() {
        return Err("交付目录包含链接或重解析点。".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (lmeta.dev(), lmeta.ino()) != (meta.dev(), meta.ino()) {
            return Err("交付目录真实身份发生变化。".into());
        }
    }
    let opened_h =
        same_file::Handle::from_file(file.try_clone().map_err(|e| io_error("复制目录句柄", e))?)
            .map_err(|e| io_error("读取打开目录身份", e))?;
    let path_h = same_file::Handle::from_path(path).map_err(|e| io_error("复核目录身份", e))?;
    if opened_h != path_h {
        return Err("交付目录真实身份发生变化。".into());
    }
    Ok(file)
}

struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn io_error(action: &str, e: io::Error) -> String {
    format!(
        "{action}失败（系统错误 {}）：{e}",
        e.raw_os_error().unwrap_or_default()
    )
}

pub fn is_reparse_or_symlink(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn check_file(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !is_reparse_or_symlink(&meta) && meta.is_file() => Ok(true),
        Ok(_) => Err("方案或清单路径包含链接、重解析点或非普通文件。".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_error("检查交付文件", e)),
    }
}

fn validate_open(file: &File, path: &Path) -> Result<(), String> {
    let handle =
        same_file::Handle::from_file(file.try_clone().map_err(|e| io_error("复制文件句柄", e))?)
            .map_err(|e| io_error("读取文件身份", e))?;
    if !check_file(path)?
        || handle != same_file::Handle::from_path(path).map_err(|e| io_error("核对文件身份", e))?
    {
        return Err("方案或清单文件身份已变化。".into());
    }
    if link_count(file)? != 1 {
        return Err("方案或清单不能是硬链接文件。".into());
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub struct FileIdentity(same_file::Handle);

impl FileIdentity {
    pub fn from_file(file: &File) -> Result<Self, String> {
        let cloned = file.try_clone().map_err(|e| io_error("复制文件句柄", e))?;
        same_file::Handle::from_file(cloned)
            .map(Self)
            .map_err(|e| io_error("读取已打开句柄身份", e))
    }

    pub fn from_path(path: &Path) -> Result<Self, String> {
        same_file::Handle::from_path(path)
            .map(Self)
            .map_err(|e| io_error("读取路径文件身份", e))
    }
}

pub fn pin_directory_handle(path: &Path) -> Result<(File, FileIdentity), String> {
    let f = pin(path)?;
    let id = FileIdentity::from_file(&f)?;
    Ok((f, id))
}

#[cfg(windows)]
enum RelativeOpen {
    Read,
    Directory { create: bool },
    CreateReadSharedFile,
    Metadata,
    Delete { directory: bool },
}

#[cfg(windows)]
fn nt_open_relative_no_reparse(
    parent_dir: &File,
    child_name: &std::ffi::OsStr,
    mode: RelativeOpen,
) -> io::Result<File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u16,
    }

    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root_directory: *mut core::ffi::c_void,
        object_name: *mut UnicodeString,
        attributes: u32,
        security_descriptor: *mut core::ffi::c_void,
        security_quality_of_service: *mut core::ffi::c_void,
    }

    #[repr(C)]
    struct IoStatusBlock {
        status_or_pointer: *mut core::ffi::c_void,
        information: usize,
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtCreateFile(
            file_handle: *mut *mut core::ffi::c_void,
            desired_access: u32,
            object_attributes: *mut ObjectAttributes,
            io_status_block: *mut IoStatusBlock,
            allocation_size: *mut i64,
            file_attributes: u32,
            share_access: u32,
            create_disposition: u32,
            create_options: u32,
            ea_buffer: *mut core::ffi::c_void,
            ea_length: u32,
        ) -> i32;
        fn RtlNtStatusToDosError(status: i32) -> u32;
    }

    let mut wide: Vec<u16> = child_name.encode_wide().collect();
    if wide.is_empty()
        || wide == [u16::from(b'.')]
        || wide == [u16::from(b'.'), u16::from(b'.')]
        || wide.iter().any(|&ch| {
            ch == 0 || ch == u16::from(b'\\') || ch == u16::from(b'/') || ch == u16::from(b':')
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid relative child component",
        ));
    }
    let byte_len = u16::try_from(wide.len().saturating_mul(2))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "component name too long"))?;

    let mut ustr = UnicodeString {
        length: byte_len,
        maximum_length: byte_len,
        buffer: wide.as_mut_ptr(),
    };
    let mut oa = ObjectAttributes {
        length: core::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: parent_dir.as_raw_handle(),
        object_name: &mut ustr,
        attributes: 0x0000_0040, // OBJ_CASE_INSENSITIVE
        security_descriptor: core::ptr::null_mut(),
        security_quality_of_service: core::ptr::null_mut(),
    };
    let mut iosb = IoStatusBlock {
        status_or_pointer: core::ptr::null_mut(),
        information: 0,
    };
    let mut handle: *mut core::ffi::c_void = core::ptr::null_mut();

    const FILE_OPEN: u32 = 1;
    const FILE_CREATE: u32 = 2;
    const FILE_OPEN_IF: u32 = 3;
    const DIRECTORY: u32 = 0x0000_0001;
    const NON_DIRECTORY: u32 = 0x0000_0040;
    const SYNCHRONOUS_NO_REPARSE: u32 = 0x0020_0000 | 0x0000_0020;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const READ_ATTRIBUTES: u32 = 0x0080;
    const SHARE_READ: u32 = 1;
    const SHARE_READ_WRITE: u32 = 3;
    const SHARE_ALL: u32 = 7;
    let (access, share, disposition, kind) = match mode {
        RelativeOpen::Read => (0x8000_0000, SHARE_READ, FILE_OPEN, NON_DIRECTORY),
        RelativeOpen::Directory { create } => (
            0x0001 | READ_ATTRIBUTES,
            SHARE_READ_WRITE,
            if create { FILE_OPEN_IF } else { FILE_OPEN },
            DIRECTORY,
        ),
        RelativeOpen::CreateReadSharedFile => (
            0x4000_0000 | READ_ATTRIBUTES,
            SHARE_READ,
            FILE_CREATE,
            NON_DIRECTORY,
        ),
        // Opening only for attributes coexists with a writer that shares only read access.
        RelativeOpen::Metadata => (READ_ATTRIBUTES, SHARE_ALL, FILE_OPEN, NON_DIRECTORY),
        RelativeOpen::Delete { directory } => (
            0x0001_0000 | READ_ATTRIBUTES,
            SHARE_ALL,
            FILE_OPEN,
            if directory { DIRECTORY } else { NON_DIRECTORY },
        ),
    };

    // SAFETY: The borrowed parent, counted UTF-16 name, attributes and writable out slots remain live for NtCreateFile.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access | SYNCHRONIZE,
            &mut oa,
            &mut iosb,
            core::ptr::null_mut(),
            0x0080, // FILE_ATTRIBUTE_NORMAL (ignored for opens)
            share,
            disposition,
            kind | SYNCHRONOUS_NO_REPARSE,
            core::ptr::null_mut(),
            0,
        )
    };
    if status < 0 {
        // STATUS_NOT_A_DIRECTORY (0xC0000103) / STATUS_FILE_IS_A_DIRECTORY (0xC00000BA)
        if status == -1_073_741_565_i32 || status == -1_073_741_638_i32 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "entry kind mismatch or reparse point",
            ));
        }
        // SAFETY: The conversion accepts any NTSTATUS and takes no pointers.
        let dos = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(dos as i32));
    }
    // SAFETY: A successful NtCreateFile transferred ownership of the new handle.
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn check_child_name(name: &std::ffi::OsStr) -> io::Result<()> {
    if Path::new(name).file_name() != Some(name)
        || name.as_encoded_bytes().contains(&0)
        || (cfg!(windows) && name.as_encoded_bytes().contains(&b':'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid child name",
        ));
    }
    Ok(())
}

#[test]
fn pinned_paths_require_one_child_name() {
    for name in ["", ".", "..", "a/b", "/a", "a/.", "a/", "a\0b"] {
        assert!(check_child_name(name.as_ref()).is_err());
    }
    #[cfg(windows)]
    for name in [r"a\b", "a:b"] {
        assert!(check_child_name(name.as_ref()).is_err());
    }
    assert!(check_child_name("文件.txt".as_ref()).is_ok());
}

#[test]
fn read_limited_accepts_maximum_limit() {
    let store = Storage::new(&std::env::temp_dir()).unwrap();
    let path = store.root.join(Uuid::new_v4().to_string());
    fs::write(&path, b"abc").unwrap();
    let result = store.read_limited(&path, usize::MAX);
    fs::remove_file(&path).unwrap();
    assert_eq!(result.unwrap().unwrap(), b"abc");
}

pub fn try_pin_child_directory_handle(
    parent_dir: &File,
    fallback_child_path: &Path,
    child_name: &std::ffi::OsStr,
) -> Result<Option<(File, FileIdentity)>, String> {
    check_child_name(child_name).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        let _ = fallback_child_path;
        let file = match nt_open_relative_no_reparse(
            parent_dir,
            child_name,
            RelativeOpen::Directory { create: false },
        ) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("交付目录包含链接、重解析点或非目录路径。".into()),
        };
        let meta = file
            .metadata()
            .map_err(|e| io_error("读取交付目录身份", e))?;
        if is_reparse_or_symlink(&meta) || !meta.is_dir() {
            return Err("交付目录包含链接、重解析点或非目录路径。".into());
        }
        let id = FileIdentity::from_file(&file)?;
        Ok(Some((file, id)))
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "linux")]
        let step_path = {
            use std::os::unix::io::AsRawFd;
            let _ = fallback_child_path;
            PathBuf::from(format!("/proc/self/fd/{}", parent_dir.as_raw_fd())).join(child_name)
        };
        #[cfg(not(target_os = "linux"))]
        let step_path = {
            let _ = (parent_dir, child_name);
            fallback_child_path.to_path_buf()
        };
        match fs::symlink_metadata(&step_path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error("检查子目录链接状态", e)),
            Ok(meta) if is_reparse_or_symlink(&meta) || !meta.is_dir() => {
                return Err("交付目录包含链接、重解析点或非目录路径。".into());
            }
            Ok(_) => {}
        }
        pin_directory_handle(&step_path).map(Some)
    }
}

pub fn pin_child_directory_handle(
    parent_dir: &File,
    fallback_child_path: &Path,
    child_name: &std::ffi::OsStr,
    create_missing: bool,
) -> Result<(File, FileIdentity), String> {
    check_child_name(child_name).map_err(|e| e.to_string())?;
    if !create_missing {
        return try_pin_child_directory_handle(parent_dir, fallback_child_path, child_name)?
            .ok_or_else(|| "目标子目录不存在。".to_owned());
    }
    #[cfg(target_os = "linux")]
    let step_path = {
        use std::os::unix::io::AsRawFd;
        let _ = fallback_child_path;
        PathBuf::from(format!("/proc/self/fd/{}", parent_dir.as_raw_fd())).join(child_name)
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    let step_path = fallback_child_path.to_path_buf();

    #[cfg(windows)]
    {
        let _ = fallback_child_path;
        let file = nt_open_relative_no_reparse(
            parent_dir,
            child_name,
            RelativeOpen::Directory { create: true },
        )
        .map_err(|e| io_error("在锁定父目录创建或打开子目录", e))?;
        let meta = file
            .metadata()
            .map_err(|e| io_error("读取交付目录身份", e))?;
        if is_reparse_or_symlink(&meta) || !meta.is_dir() {
            return Err("交付目录包含链接、重解析点或非目录路径。".into());
        }
        let id = FileIdentity::from_file(&file)?;
        Ok((file, id))
    }
    #[cfg(not(windows))]
    {
        match fs::create_dir(&step_path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io_error("在锁定父目录创建子目录", e)),
        }
        try_pin_child_directory_handle(parent_dir, fallback_child_path, child_name)?
            .ok_or_else(|| "创建后目标子目录不存在。".to_owned())
    }
}

/// Creates a new file relative to a verified parent. On Windows, readers can open
/// it while writes, renames and deletes by other handles are denied.
pub fn create_read_shared_file_in_pinned_dir(
    parent_dir: &File,
    fallback_path: &Path,
    file_name: &std::ffi::OsStr,
) -> io::Result<File> {
    check_child_name(file_name)?;
    #[cfg(windows)]
    {
        let _ = fallback_path;
        nt_open_relative_no_reparse(parent_dir, file_name, RelativeOpen::CreateReadSharedFile)
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "linux")]
        let path = {
            use std::os::fd::AsRawFd;
            let _ = fallback_path;
            PathBuf::from(format!("/proc/self/fd/{}", parent_dir.as_raw_fd())).join(file_name)
        };
        #[cfg(not(target_os = "linux"))]
        let path = {
            let _ = (parent_dir, file_name);
            fallback_path.to_path_buf()
        };
        OpenOptions::new().write(true).create_new(true).open(path)
    }
}

/// Reads file identity and length without taking data-read access or blocking a writer.
#[cfg(windows)]
pub fn inspect_file_in_pinned_dir(
    parent_dir: &File,
    file_name: &std::ffi::OsStr,
) -> io::Result<(FileIdentity, u64, std::time::SystemTime)> {
    let file = nt_open_relative_no_reparse(parent_dir, file_name, RelativeOpen::Metadata)?;
    let meta = file.metadata()?;
    if !meta.is_file() || is_reparse_or_symlink(&meta) || link_count(&file).unwrap_or(2) != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsafe file for cleanup",
        ));
    }
    Ok((
        FileIdentity::from_file(&file).map_err(io::Error::other)?,
        meta.len(),
        meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH),
    ))
}

/// Requests deletion by the same verified handle. An active log writer's share mode
/// denies the open, and the filesystem rejects a directory that has become nonempty.
#[cfg(windows)]
pub fn remove_entry_in_pinned_dir(
    parent_dir: &File,
    name: &std::ffi::OsStr,
    expected_file: Option<&FileIdentity>,
) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{
            FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
        },
    };

    let directory = expected_file.is_none();
    let entry = nt_open_relative_no_reparse(parent_dir, name, RelativeOpen::Delete { directory })?;
    let meta = entry.metadata()?;
    if is_reparse_or_symlink(&meta)
        || meta.is_dir() != directory
        || (expected_file.is_some() && (!meta.is_file() || link_count(&entry).unwrap_or(2) != 1))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsafe entry for cleanup",
        ));
    }
    if let Some(expected) = expected_file
        && FileIdentity::from_file(&entry).map_err(io::Error::other)? != *expected
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "entry identity changed",
        ));
    }

    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // The live handle owns DELETE access and still refers to the verified entry.
    // SAFETY: The live handle has DELETE access, and `info` is the matching initialized disposition payload.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(entry.as_raw_handle()),
            FileDispositionInfo,
            (&raw const info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    }
    .map_err(|e| io::Error::from_raw_os_error(e.code().0))
}

pub fn try_open_read_in_pinned_dir(
    parent_dir: &File,
    fallback_path: &Path,
    file_name: &std::ffi::OsStr,
) -> Result<Option<(File, FileIdentity, u64)>, String> {
    check_child_name(file_name).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        let file = match nt_open_relative_no_reparse(parent_dir, file_name, RelativeOpen::Read) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("目标路径包含链接、重解析点或非普通文件。".into()),
        };
        let fmeta = file
            .metadata()
            .map_err(|e| io_error("读取已打开文件元数据", e))?;
        if is_reparse_or_symlink(&fmeta) || !fmeta.is_file() {
            return Err("已打开句柄不是普通文件。".into());
        }
        let opened_id = FileIdentity::from_file(&file)?;
        if !fallback_path.as_os_str().is_empty() {
            let lmeta =
                fs::symlink_metadata(fallback_path).map_err(|e| io_error("复核文件链接状态", e))?;
            if is_reparse_or_symlink(&lmeta) || !lmeta.is_file() {
                return Err("目标路径包含链接、重解析点或非普通文件。".into());
            }
            let path_id = FileIdentity::from_path(fallback_path)?;
            if opened_id != path_id {
                return Err("打开期间文件真实身份发生变化。".into());
            }
        }
        Ok(Some((file, opened_id, fmeta.len())))
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "linux")]
        let step_path = {
            use std::os::unix::io::AsRawFd;
            let _ = fallback_path;
            PathBuf::from(format!("/proc/self/fd/{}", parent_dir.as_raw_fd())).join(file_name)
        };
        #[cfg(not(target_os = "linux"))]
        let step_path = {
            let _ = (parent_dir, file_name);
            fallback_path.to_path_buf()
        };

        let lmeta = match fs::symlink_metadata(&step_path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error("读取文件链接状态", e)),
        };
        if is_reparse_or_symlink(&lmeta) || !lmeta.is_file() {
            return Err("目标路径包含链接、重解析点或非普通文件。".into());
        }
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // O_NOFOLLOW (0o400_000) | O_NONBLOCK (0o004_000) prevents symlink-follow & FIFO hang!
            opts.custom_flags(0o400_000 | 0o004_000);
        }
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(0o100_000 | 0o004_000);
        }
        let file = opts
            .open(&step_path)
            .map_err(|e| io_error("打开受固定目录保护的文件", e))?;
        let fmeta = file
            .metadata()
            .map_err(|e| io_error("读取已打开文件元数据", e))?;
        if is_reparse_or_symlink(&fmeta) || !fmeta.is_file() {
            return Err("已打开句柄不是普通文件。".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (lmeta.dev(), lmeta.ino()) != (fmeta.dev(), fmeta.ino()) {
                return Err("打开期间文件真实身份发生变化。".into());
            }
        }
        let lmeta_after =
            fs::symlink_metadata(&step_path).map_err(|e| io_error("复核文件链接状态", e))?;
        if is_reparse_or_symlink(&lmeta_after) || !lmeta_after.is_file() {
            return Err("打开期间目标路径变为链接、重解析点或非普通文件。".into());
        }
        let opened_id = FileIdentity::from_file(&file)?;
        let path_id = FileIdentity::from_path(&step_path)?;
        if opened_id != path_id {
            return Err("打开期间文件真实身份发生变化。".into());
        }
        Ok(Some((file, opened_id, fmeta.len())))
    }
}

pub fn open_read_in_pinned_dir(
    parent_dir: &File,
    fallback_path: &Path,
    file_name: &std::ffi::OsStr,
) -> Result<(File, FileIdentity, u64), String> {
    try_open_read_in_pinned_dir(parent_dir, fallback_path, file_name)?
        .ok_or_else(|| "目标文件不存在。".to_owned())
}

pub fn open_exclusive_temp_file_in_pinned_dir(
    parent_dir: &File,
    fallback_parent: &Path,
    temp_name: &str,
) -> Result<(File, PathBuf), String> {
    check_child_name(temp_name.as_ref()).map_err(|e| e.to_string())?;
    #[cfg(target_os = "linux")]
    let temp_path = {
        use std::os::unix::io::AsRawFd;
        let _ = fallback_parent;
        PathBuf::from(format!("/proc/self/fd/{}", parent_dir.as_raw_fd())).join(temp_name)
    };
    #[cfg(not(target_os = "linux"))]
    let temp_path = {
        let _ = parent_dir;
        fallback_parent.join(temp_name)
    };

    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Exclusive `share_mode(0)` + `GENERIC_READ | GENERIC_WRITE | DELETE` so nobody can open,
        // swap, or delete the staged file and `SetFileInformationByHandle(FileRenameInfo)` can
        // atomically rename the STILL-OPEN handle directly to the destination!
        opts.access_mode(0x8000_0000 | 0x4000_0000 | 0x0001_0000)
            .share_mode(0);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o644);
    }
    let f = opts
        .open(&temp_path)
        .map_err(|e| io_error("创建独占临时文件", e))?;
    Ok((f, temp_path))
}

pub fn commit_open_temp_file_no_overwrite(
    temp_file: &File,
    parent_dir: &File,
    temp_path: &Path,
    target_path: &Path,
    target_name: &std::ffi::OsStr,
) -> Result<(), String> {
    check_child_name(target_name).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{FILE_RENAME_INFO, FileRenameInfo, SetFileInformationByHandle},
        };
        let _ = (parent_dir, temp_path, target_name);
        let wide: Vec<u16> = target_path.as_os_str().encode_wide().collect();
        let byte_len = wide.len().saturating_mul(std::mem::size_of::<u16>());
        let total_bytes = std::mem::size_of::<FILE_RENAME_INFO>().saturating_add(byte_len);
        let mut backing = vec![0u64; total_bytes.div_ceil(8)];
        // SAFETY: The aligned backing covers FILE_RENAME_INFO and the full UTF-16 name; the file remains open.
        unsafe {
            let info_ptr = backing.as_mut_ptr() as *mut FILE_RENAME_INFO;
            info_ptr.write(FILE_RENAME_INFO {
                RootDirectory: HANDLE::default(),
                FileNameLength: byte_len as u32,
                ..Default::default()
            });
            let dst_name = std::ptr::addr_of_mut!((*info_ptr).FileName) as *mut u16;
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst_name, wide.len());
            SetFileInformationByHandle(
                HANDLE(temp_file.as_raw_handle()),
                FileRenameInfo,
                info_ptr as *const core::ffi::c_void,
                total_bytes as u32,
            )
            .map_err(|e| {
                io_error(
                    "按句柄原子提交新目标文件",
                    io::Error::from_raw_os_error(e.code().0),
                )
            })?;
        }
        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            sync_directory(parent)?;
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::io::AsRawFd;
        unsafe extern "C" {
            fn linkat(
                olddirfd: i32,
                oldpath: *const std::ffi::c_char,
                newdirfd: i32,
                newpath: *const std::ffi::c_char,
                flags: i32,
            ) -> i32;
        }
        const AT_FDCWD: i32 = -100;
        const AT_SYMLINK_FOLLOW: i32 = 0x400;
        let _ = target_path;
        let fd_path = CString::new(format!("/proc/self/fd/{}", temp_file.as_raw_fd()))
            .map_err(|_| "临时句柄路径无效。".to_owned())?;
        let dst_name = CString::new(target_name.as_bytes())
            .map_err(|_| "目标文件名包含空字节。".to_owned())?;
        // SAFETY: Both C strings and the open file descriptors remain live through linkat.
        let rc = unsafe {
            linkat(
                AT_FDCWD,
                fd_path.as_ptr(),
                parent_dir.as_raw_fd(),
                dst_name.as_ptr(),
                AT_SYMLINK_FOLLOW,
            )
        };
        if rc != 0 {
            return Err(io_error(
                "按句柄原子链接新目标文件",
                io::Error::last_os_error(),
            ));
        }
        let _ = fs::remove_file(temp_path);
        parent_dir
            .sync_all()
            .map_err(|e| io_error("同步父目录句柄", e))?;
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (temp_file, parent_dir, target_name);
        fs::hard_link(temp_path, target_path).map_err(|e| io_error("原子链接新目标文件", e))?;
        let _ = fs::remove_file(temp_path);
        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            sync_directory(parent)?;
        }
        Ok(())
    }
}

pub fn is_same_existing_file(a: &Path, b: &Path) -> bool {
    same_file::is_same_file(a, b).unwrap_or(false)
}

pub fn link_count(file: &File) -> Result<u64, String> {
    #[cfg(windows)]
    let links = {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `file` owns the borrowed handle and `info` is a writable output record.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
            .map_err(|_| "文件链接数量无法读取。")?;
        u64::from(info.nNumberOfLinks)
    };
    #[cfg(unix)]
    let links = {
        use std::os::unix::fs::MetadataExt;
        file.metadata()
            .map_err(|e| io_error("读取文件身份", e))?
            .nlink()
    };
    #[cfg(not(any(unix, windows)))]
    let links = 1;
    Ok(links)
}

fn rename_file(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::{
            Win32::Storage::FileSystem::{
                MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
            },
            core::PCWSTR,
        };
        let from: Vec<_> = from.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<_> = to.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut flags = MOVEFILE_WRITE_THROUGH;
        if replace {
            flags |= MOVEFILE_REPLACE_EXISTING;
        }
        // SAFETY: Both UTF-16 paths are NUL-terminated and live for the duration of the call.
        unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), flags) }
            .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))
    }
    #[cfg(not(windows))]
    {
        if replace {
            fs::rename(from, to)
        } else {
            fs::hard_link(from, to)?;
            fs::remove_file(from)
        }
    }
}

fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|e| io_error("同步交付目录", e))?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
