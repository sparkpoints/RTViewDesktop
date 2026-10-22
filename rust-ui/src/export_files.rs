//! 成对导出文件的同目录事务保存工具。
//!
//! 两个目标必须位于同一目录。独占创建的事务目录用于串行化写入，并在提交记录持久化前保留原文件。
//! 两个路径对读取者并非原子可见；进程中断后的未提交事务需通过 [`recover_pair`] 显式回滚。

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const TRANSACTION_DIR: &str = ".rtview-export-transaction";
const JOURNAL: &str = "journal";
const FIRST_STAGE: &str = "first.stage";
const SECOND_STAGE: &str = "second.stage";
const FIRST_BACKUP: &str = "first.backup";
const SECOND_BACKUP: &str = "second.backup";

/// UI 对目标覆盖行为的明确授权。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverwriteAuthorization {
    Deny,
    Allow,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportInspection {
    first: PathBuf,
    second: PathBuf,
    first_snapshot: Option<FileIdentity>,
    second_snapshot: Option<FileIdentity>,
    existing: Vec<PathBuf>,
}

/// 覆盖检查的结果；保存时应将同一实例传回 [`save_pair`]。
impl ExportInspection {
    /// 返回检查时已存在的普通目标文件。
    pub fn existing_paths(&self) -> &[PathBuf] {
        &self.existing
    }

    /// 检查时任一目标存在时返回 `true`。
    pub fn requires_overwrite(&self) -> bool {
        !self.existing.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportOutcome {
    NotCommitted,
    Committed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryOutcome {
    NothingToRecover,
    RolledBack,
    CommittedCleanup,
    OrphanCleanup,
}

#[derive(Debug)]
pub enum ExportError {
    Io {
        operation: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    DifferentDirectories,
    InvalidTarget(PathBuf),
    UnsupportedPath(PathBuf),
    OverwriteRequired(Vec<PathBuf>),
    TargetChanged(PathBuf),
    RecoveryRequired {
        transaction: PathBuf,
    },
    InvalidJournal {
        transaction: PathBuf,
        reason: &'static str,
    },
    RecoveryConflict(PathBuf),
    RollbackFailed {
        cause: String,
        rollback: String,
        transaction: PathBuf,
    },
    CleanupFailed {
        outcome: ExportOutcome,
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                operation,
                path,
                source,
            } => write!(f, "{operation} {}：{source}", path.display()),
            Self::DifferentDirectories => write!(f, "两个导出目标必须位于同一目录"),
            Self::InvalidTarget(path) => {
                write!(f, "导出目标不是普通文件或目标路径无效：{}", path.display())
            }
            Self::UnsupportedPath(path) => {
                write!(f, "导出路径名称无法安全记录：{}", path.display())
            }
            Self::OverwriteRequired(paths) => {
                write!(f, "需要确认覆盖 {} 个已存在文件", paths.len())
            }
            Self::TargetChanged(path) => write!(f, "确认后导出目标已发生变化：{}", path.display()),
            Self::RecoveryRequired { transaction } => write!(
                f,
                "存在未完成的导出事务，请先恢复：{}",
                transaction.display()
            ),
            Self::InvalidJournal {
                transaction,
                reason,
            } => write!(
                f,
                "导出事务记录损坏（{reason}），已保留现场：{}",
                transaction.display()
            ),
            Self::RecoveryConflict(path) => {
                write!(f, "恢复发现文件已被外部更改，未覆盖：{}", path.display())
            }
            Self::RollbackFailed {
                cause,
                rollback,
                transaction,
            } => write!(
                f,
                "导出失败：{cause}；回滚失败：{rollback}；事务资料保留于 {}",
                transaction.display()
            ),
            Self::CleanupFailed {
                outcome,
                path,
                source,
            } => write!(
                f,
                "事务清理失败（{outcome:?}），路径 {}：{source}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Io { source, .. } | Self::CleanupFailed { source, .. } = self {
            Some(source)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FileIdentity {
    digest: String,
    len: u64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl FileIdentity {
    fn from_file(path: &Path) -> Result<Self, ExportError> {
        let path_metadata =
            fs::symlink_metadata(path).map_err(|e| io_error("读取目标", path, e))?;
        if !path_metadata.file_type().is_file() {
            return Err(ExportError::InvalidTarget(path.to_path_buf()));
        }
        let mut file = File::open(path).map_err(|e| io_error("打开目标", path, e))?;
        let opened_metadata = file
            .metadata()
            .map_err(|e| io_error("检查已打开目标", path, e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if path_metadata.dev() != opened_metadata.dev()
                || path_metadata.ino() != opened_metadata.ino()
            {
                return Err(ExportError::TargetChanged(path.to_path_buf()));
            }
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|e| io_error("读取目标", path, e))?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            digest: sha256_hex(&bytes),
            len: opened_metadata.len(),
            #[cfg(unix)]
            dev: opened_metadata.dev(),
            #[cfg(unix)]
            ino: opened_metadata.ino(),
        })
    }
}

fn io_error(operation: &'static str, path: &Path, source: io::Error) -> ExportError {
    ExportError::Io {
        operation,
        path: path.to_path_buf(),
        source,
    }
}

fn normalize_targets(
    first: &Path,
    second: &Path,
) -> Result<(PathBuf, PathBuf, PathBuf), ExportError> {
    let first_parent = first
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let second_parent = second
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent =
        fs::canonicalize(first_parent).map_err(|e| io_error("解析目标目录", first_parent, e))?;
    let other_parent =
        fs::canonicalize(second_parent).map_err(|e| io_error("解析目标目录", second_parent, e))?;
    if parent != other_parent {
        return Err(ExportError::DifferentDirectories);
    }
    let first_name = first
        .file_name()
        .ok_or_else(|| ExportError::InvalidTarget(first.into()))?;
    let second_name = second
        .file_name()
        .ok_or_else(|| ExportError::InvalidTarget(second.into()))?;
    if first_name == second_name {
        return Err(ExportError::InvalidTarget(first.into()));
    }
    let first = parent.join(first_name);
    let second = parent.join(second_name);
    if first_name.to_str().is_none() || second_name.to_str().is_none() {
        return Err(ExportError::UnsupportedPath(first));
    }
    Ok((parent, first, second))
}

fn inspect_target(path: &Path) -> Result<Option<FileIdentity>, ExportError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.file_type().is_file() => {
            Err(ExportError::InvalidTarget(path.into()))
        }
        Ok(_) => FileIdentity::from_file(path).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error("检查目标", path, e)),
    }
}

fn transaction_path(parent: &Path) -> PathBuf {
    parent.join(TRANSACTION_DIR)
}

fn create_private_transaction_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)
    }
}

pub fn inspect_pair(first: &Path, second: &Path) -> Result<ExportInspection, ExportError> {
    let (parent, first, second) = normalize_targets(first, second)?;
    let transaction = transaction_path(&parent);
    match fs::symlink_metadata(&transaction) {
        Ok(_) => return Err(ExportError::RecoveryRequired { transaction }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error("检查事务目录", &transaction, error)),
    }
    let first_snapshot = inspect_target(&first)?;
    let second_snapshot = inspect_target(&second)?;
    let mut existing = Vec::new();
    if first_snapshot.is_some() {
        existing.push(first.clone());
    }
    if second_snapshot.is_some() {
        existing.push(second.clone());
    }
    Ok(ExportInspection {
        first,
        second,
        first_snapshot,
        second_snapshot,
        existing,
    })
}

pub fn save_pair(
    inspection: ExportInspection,
    first_bytes: &[u8],
    second_bytes: &[u8],
    authorization: OverwriteAuthorization,
) -> Result<(), ExportError> {
    if inspection.requires_overwrite() && authorization != OverwriteAuthorization::Allow {
        return Err(ExportError::OverwriteRequired(inspection.existing));
    }
    let parent = inspection
        .first
        .parent()
        .expect("normalized target has parent");
    let txn = transaction_path(parent);
    verify_snapshot(&inspection.first, &inspection.first_snapshot)?;
    verify_snapshot(&inspection.second, &inspection.second_snapshot)?;
    create_private_transaction_dir(&txn).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            ExportError::RecoveryRequired {
                transaction: txn.clone(),
            }
        } else {
            io_error("创建事务目录", &txn, e)
        }
    })?;
    let result = save_in_transaction(&inspection, first_bytes, second_bytes, &txn);
    if let Err(error) = result {
        if txn.join(JOURNAL).exists() {
            match recover_pair(&inspection.first, &inspection.second) {
                Ok(RecoveryOutcome::RolledBack) => return Err(error),
                Ok(RecoveryOutcome::CommittedCleanup) => {
                    return Err(ExportError::CleanupFailed {
                        outcome: ExportOutcome::Committed,
                        path: txn,
                        source: io::Error::new(io::ErrorKind::Other, error.to_string()),
                    });
                }
                Ok(RecoveryOutcome::NothingToRecover | RecoveryOutcome::OrphanCleanup) => {}
                Err(recovery) => {
                    return Err(ExportError::RollbackFailed {
                        cause: error.to_string(),
                        rollback: recovery.to_string(),
                        transaction: txn,
                    });
                }
            }
        }
        match remove_transaction(&txn) {
            Ok(()) => return Err(error),
            Err(cleanup) => {
                return Err(ExportError::CleanupFailed {
                    outcome: ExportOutcome::NotCommitted,
                    path: txn,
                    source: cleanup,
                });
            }
        }
    }
    remove_transaction(&txn).map_err(|e| ExportError::CleanupFailed {
        outcome: ExportOutcome::Committed,
        path: txn,
        source: e,
    })
}

fn verify_snapshot(path: &Path, expected: &Option<FileIdentity>) -> Result<(), ExportError> {
    let actual = inspect_target(path)?;
    if &actual != expected {
        return Err(ExportError::TargetChanged(path.into()));
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct Journal {
    committed: bool,
    first_name: String,
    second_name: String,
    first_old: Option<FileIdentity>,
    second_old: Option<FileIdentity>,
    first_new: FileIdentity,
    second_new: FileIdentity,
}

fn identity_for(path: &Path) -> Result<FileIdentity, ExportError> {
    FileIdentity::from_file(path)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), ExportError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| io_error("独占创建事务文件", path, e))?;
    #[cfg(test)]
    let forced_short_write = TEST_FAULTS.with(|faults| {
        let mut faults = faults.borrow_mut();
        if let Some(limit) = faults.short_write.take() {
            Some(limit)
        } else {
            None
        }
    });
    #[cfg(test)]
    if let Some(limit) = forced_short_write {
        file.write_all(&bytes[..bytes.len().min(limit)])
            .map_err(|e| io_error("写入事务文件", path, e))?;
        return Err(io_error(
            "写入事务文件",
            path,
            io::Error::new(io::ErrorKind::WriteZero, "injected disk full"),
        ));
    }
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| io_error("写入事务文件", path, e))
}

fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn save_in_transaction(
    inspection: &ExportInspection,
    first: &[u8],
    second: &[u8],
    txn: &Path,
) -> Result<(), ExportError> {
    let first_stage = txn.join(FIRST_STAGE);
    let second_stage = txn.join(SECOND_STAGE);
    if let Err(error) = write_new(&first_stage, first) {
        return Err(error);
    }
    if let Err(error) = write_new(&second_stage, second) {
        return Err(error);
    }
    let journal = Journal {
        committed: false,
        first_name: inspection
            .first
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned(),
        second_name: inspection
            .second
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned(),
        first_old: inspection.first_snapshot.clone(),
        second_old: inspection.second_snapshot.clone(),
        first_new: identity_for(&first_stage)?,
        second_new: identity_for(&second_stage)?,
    };
    write_journal(txn, &journal)?;
    sync_dir(txn).map_err(|e| io_error("同步事务目录", txn, e))?;

    let install_result = install_one(&inspection.first, &first_stage, &inspection.first_snapshot)
        .and_then(|()| {
            #[cfg(test)]
            if TEST_FAULTS.with(|faults| faults.borrow_mut().fail_second_install) {
                return Err(io_error(
                    "安装导出文件",
                    &inspection.second,
                    io::Error::other("injected second install failure"),
                ));
            }
            install_one(
                &inspection.second,
                &second_stage,
                &inspection.second_snapshot,
            )
        });
    if let Err(cause) = install_result {
        return match rollback(&inspection.first, &inspection.second, &journal, txn) {
            Ok(()) => Err(cause),
            Err(rollback) => Err(ExportError::RollbackFailed {
                cause: cause.to_string(),
                rollback,
                transaction: txn.into(),
            }),
        };
    }
    let mut committed = journal;
    committed.committed = true;
    write_journal(txn, &committed)?;
    sync_dir(txn).map_err(|e| io_error("同步提交记录", txn, e))?;
    Ok(())
}

fn install_one(target: &Path, stage: &Path, old: &Option<FileIdentity>) -> Result<(), ExportError> {
    verify_snapshot(target, old)?;
    if old.is_some() {
        let backup = stage
            .parent()
            .unwrap()
            .join(if stage.file_name().unwrap() == FIRST_STAGE {
                FIRST_BACKUP
            } else {
                SECOND_BACKUP
            });
        fs::rename(target, &backup).map_err(|e| io_error("保护原文件", target, e))?;
        if let Err(e) = sync_dir(target.parent().unwrap()) {
            return Err(io_error("同步原文件保护", target, e));
        }
    }
    match fs::hard_link(stage, target) {
        Ok(()) => Ok(()),
        Err(e) => Err(io_error("安装导出文件", target, e)),
    }
}

fn write_journal(txn: &Path, journal: &Journal) -> Result<(), ExportError> {
    let bytes = encode_journal(journal);
    let path = txn.join(JOURNAL);
    let temp = txn.join("journal.next");
    write_new(&temp, bytes.as_bytes())?;
    fs::rename(&temp, &path).map_err(|e| io_error("更新事务记录", &path, e))?;
    sync_dir(txn).map_err(|e| io_error("同步事务记录", txn, e))
}

fn encode_journal(j: &Journal) -> String {
    format!(
        "RTVIEW-EXPORT-1\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
        if j.committed { "C" } else { "P" },
        hex(j.first_name.as_bytes()),
        hex(j.second_name.as_bytes()),
        encode_optional_identity(&j.first_old),
        encode_optional_identity(&j.second_old),
        encode_identity(&j.first_new),
        encode_identity(&j.second_new),
        sha256_hex(
            format!(
                "{}{}{}{}{}{}{}",
                j.first_name,
                j.second_name,
                encode_optional_identity(&j.first_old),
                encode_optional_identity(&j.second_old),
                encode_identity(&j.first_new),
                encode_identity(&j.second_new),
                if j.committed { "C" } else { "P" }
            )
            .as_bytes()
        )
    )
}

fn decode_journal(bytes: &[u8], txn: &Path) -> Result<Journal, ExportError> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid_journal(txn, "编码"))?;
    let fields: Vec<_> = text.lines().collect();
    if fields.len() != 9 || fields[0] != "RTVIEW-EXPORT-1" {
        return Err(invalid_journal(txn, "格式"));
    }
    let committed = match fields[1] {
        "C" => true,
        "P" => false,
        _ => return Err(invalid_journal(txn, "状态")),
    };
    let first_name =
        String::from_utf8(unhex(fields[2]).ok_or_else(|| invalid_journal(txn, "文件名"))?)
            .map_err(|_| invalid_journal(txn, "文件名"))?;
    let second_name =
        String::from_utf8(unhex(fields[3]).ok_or_else(|| invalid_journal(txn, "文件名"))?)
            .map_err(|_| invalid_journal(txn, "文件名"))?;
    if Path::new(&first_name).file_name().and_then(|n| n.to_str()) != Some(first_name.as_str())
        || Path::new(&second_name).file_name().and_then(|n| n.to_str())
            != Some(second_name.as_str())
        || first_name == second_name
    {
        return Err(invalid_journal(txn, "目标名称"));
    }
    let first_old =
        decode_optional_identity(fields[4]).ok_or_else(|| invalid_journal(txn, "原文件记录"))?;
    let second_old = decode_optional_identity(fields[5])
        .ok_or_else(|| invalid_journal(txn, "原 sidecar 记录"))?;
    let first_new = decode_identity(fields[6]).ok_or_else(|| invalid_journal(txn, "新文件记录"))?;
    let second_new =
        decode_identity(fields[7]).ok_or_else(|| invalid_journal(txn, "新 sidecar 记录"))?;
    let journal = Journal {
        committed,
        first_name,
        second_name,
        first_old,
        second_old,
        first_new,
        second_new,
    };
    let canonical = encode_journal(&journal);
    if canonical.lines().last() != Some(fields[8]) {
        return Err(invalid_journal(txn, "校验和"));
    }
    Ok(journal)
}

fn invalid_journal(txn: &Path, reason: &'static str) -> ExportError {
    ExportError::InvalidJournal {
        transaction: txn.into(),
        reason,
    }
}

fn encode_identity(id: &FileIdentity) -> String {
    #[cfg(unix)]
    {
        format!("{}:{}:{}:{}", id.digest, id.len, id.dev, id.ino)
    }
    #[cfg(not(unix))]
    {
        format!("{}:{}", id.digest, id.len)
    }
}
fn decode_identity(value: &str) -> Option<FileIdentity> {
    let p: Vec<_> = value.split(':').collect();
    #[cfg(unix)]
    {
        if p.len() != 4 {
            return None;
        }
        Some(FileIdentity {
            digest: p[0].into(),
            len: p[1].parse().ok()?,
            dev: p[2].parse().ok()?,
            ino: p[3].parse().ok()?,
        })
    }
    #[cfg(not(unix))]
    {
        if p.len() != 2 {
            return None;
        }
        Some(FileIdentity {
            digest: p[0].into(),
            len: p[1].parse().ok()?,
        })
    }
}
fn encode_optional_identity(id: &Option<FileIdentity>) -> String {
    id.as_ref()
        .map(encode_identity)
        .unwrap_or_else(|| "-".into())
}
fn decode_optional_identity(value: &str) -> Option<Option<FileIdentity>> {
    if value == "-" {
        Some(None)
    } else {
        decode_identity(value).map(Some)
    }
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn current_identity(path: &Path) -> Result<Option<FileIdentity>, ExportError> {
    inspect_target(path)
}

fn rollback(first: &Path, second: &Path, journal: &Journal, txn: &Path) -> Result<(), String> {
    let first_backup = txn.join(FIRST_BACKUP);
    let second_backup = txn.join(SECOND_BACKUP);
    validate_rollback_one(
        first,
        journal.first_old.as_ref(),
        &journal.first_new,
        &first_backup,
    )?;
    validate_rollback_one(
        second,
        journal.second_old.as_ref(),
        &journal.second_new,
        &second_backup,
    )?;
    rollback_one(
        first,
        journal.first_old.as_ref(),
        &journal.first_new,
        &first_backup,
    )?;
    rollback_one(
        second,
        journal.second_old.as_ref(),
        &journal.second_new,
        &second_backup,
    )?;
    Ok(())
}

fn validate_rollback_one(
    target: &Path,
    old: Option<&FileIdentity>,
    new: &FileIdentity,
    backup: &Path,
) -> Result<(), String> {
    let current = current_identity(target).map_err(|e| e.to_string())?;
    if current.as_ref() != Some(new) && current.as_ref() != old && current.is_some() {
        return Err(format!("恢复冲突：{}", target.display()));
    }
    if let Some(expected) = old {
        let saved = current_identity(backup).map_err(|e| e.to_string())?;
        if saved.as_ref() != Some(expected) && current.as_ref() != Some(expected) {
            return Err(format!("原文件备份缺失或已变化：{}", backup.display()));
        }
    }
    Ok(())
}

fn rollback_one(
    target: &Path,
    old: Option<&FileIdentity>,
    new: &FileIdentity,
    backup: &Path,
) -> Result<(), String> {
    let current = current_identity(target).map_err(|e| e.to_string())?;
    if current.as_ref() == Some(new) {
        fs::remove_file(target).map_err(|e| e.to_string())?;
    } else if current.is_some() && current.as_ref() != old {
        return Err(format!("恢复冲突：{}", target.display()));
    }
    if let Some(expected) = old {
        let saved = current_identity(backup).map_err(|e| e.to_string())?;
        if saved.as_ref() == Some(expected) {
            if current_identity(target)
                .map_err(|e| e.to_string())?
                .is_none()
            {
                fs::hard_link(backup, target).map_err(|e| e.to_string())?;
            }
        } else if current_identity(target)
            .map_err(|e| e.to_string())?
            .as_ref()
            != Some(expected)
        {
            return Err(format!("原文件备份缺失或已变化：{}", backup.display()));
        }
    }
    Ok(())
}

pub fn recover_pair(first: &Path, second: &Path) -> Result<RecoveryOutcome, ExportError> {
    let (parent, requested_first, requested_second) = normalize_targets(first, second)?;
    let txn = transaction_path(&parent);
    match fs::symlink_metadata(&txn) {
        Ok(metadata) if metadata.file_type().is_dir() && !metadata.file_type().is_symlink() => {}
        Ok(_) => {
            return Err(ExportError::InvalidJournal {
                transaction: txn,
                reason: "事务路径不是普通目录",
            });
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(RecoveryOutcome::NothingToRecover);
        }
        Err(e) => return Err(io_error("检查事务目录", &txn, e)),
    }
    let journal_path = txn.join(JOURNAL);
    let journal_bytes = match fs::read(&journal_path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            validate_transaction_entries(&txn).map_err(|reason| invalid_journal(&txn, reason))?;
            remove_transaction(&txn).map_err(|e| ExportError::CleanupFailed {
                outcome: ExportOutcome::NotCommitted,
                path: txn,
                source: e,
            })?;
            return Ok(RecoveryOutcome::OrphanCleanup);
        }
        Err(e) => return Err(io_error("读取事务记录", &journal_path, e)),
    };
    let journal = decode_journal(&journal_bytes, &txn)?;
    if requested_first.file_name().and_then(|x| x.to_str()) != Some(&journal.first_name)
        || requested_second.file_name().and_then(|x| x.to_str()) != Some(&journal.second_name)
    {
        return Err(ExportError::RecoveryConflict(requested_first));
    }
    let actual_first = parent.join(&journal.first_name);
    let actual_second = parent.join(&journal.second_name);
    if journal.committed {
        verify_recovery_state(&actual_first, &journal.first_new)?;
        verify_recovery_state(&actual_second, &journal.second_new)?;
        verify_backup(&txn.join(FIRST_BACKUP), &journal.first_old)?;
        verify_backup(&txn.join(SECOND_BACKUP), &journal.second_old)?;
        remove_transaction(&txn).map_err(|e| ExportError::CleanupFailed {
            outcome: ExportOutcome::Committed,
            path: txn,
            source: e,
        })?;
        return Ok(RecoveryOutcome::CommittedCleanup);
    }
    rollback(&actual_first, &actual_second, &journal, &txn).map_err(|rollback| {
        ExportError::RollbackFailed {
            cause: "显式恢复未提交事务".into(),
            rollback,
            transaction: txn.clone(),
        }
    })?;
    sync_dir(&parent).map_err(|e| io_error("同步恢复结果", &parent, e))?;
    remove_transaction(&txn).map_err(|e| ExportError::CleanupFailed {
        outcome: ExportOutcome::NotCommitted,
        path: txn,
        source: e,
    })?;
    Ok(RecoveryOutcome::RolledBack)
}

fn validate_transaction_entries(txn: &Path) -> Result<(), &'static str> {
    let allowed = [
        JOURNAL,
        "journal.next",
        FIRST_STAGE,
        SECOND_STAGE,
        FIRST_BACKUP,
        SECOND_BACKUP,
    ];
    for entry in fs::read_dir(txn).map_err(|_| "无法读取事务目录")? {
        let entry = entry.map_err(|_| "无法读取事务目录项")?;
        if !allowed.contains(&entry.file_name().to_str().unwrap_or_default()) {
            return Err("事务目录含未知文件");
        }
        let metadata = fs::symlink_metadata(entry.path()).map_err(|_| "无法读取事务文件属性")?;
        if !metadata.file_type().is_file() {
            return Err("事务目录含非普通文件");
        }
    }
    Ok(())
}

fn verify_recovery_state(path: &Path, expected: &FileIdentity) -> Result<(), ExportError> {
    let actual = current_identity(path)?;
    if actual.as_ref() == Some(expected) {
        Ok(())
    } else {
        Err(ExportError::RecoveryConflict(path.into()))
    }
}

fn verify_backup(path: &Path, expected: &Option<FileIdentity>) -> Result<(), ExportError> {
    let actual = current_identity(path)?;
    if &actual == expected {
        Ok(())
    } else {
        Err(ExportError::RecoveryConflict(path.into()))
    }
}

fn remove_transaction(txn: &Path) -> io::Result<()> {
    #[cfg(test)]
    if TEST_FAULTS.with(|faults| faults.borrow_mut().fail_cleanup) {
        return Err(io::Error::other("injected cleanup failure"));
    }
    for entry in fs::read_dir(txn)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        if !metadata.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "事务目录含非普通文件",
            ));
        }
        fs::remove_file(entry.path())?;
    }
    fs::remove_dir(txn)?;
    if let Some(parent) = txn.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

// Small self-contained SHA-256 implementation keeps journal and data checks
// independent of platform hash randomization and external dependencies.
fn sha256_hex(input: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut data = input.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    let mut h = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    for chunk in data.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).take(16).enumerate() {
            w[i] = u32::from_be_bytes(word.try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(value);
        }
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

#[cfg(test)]
std::thread_local! {
    static TEST_FAULTS: std::cell::RefCell<TestFaults> =
        std::cell::RefCell::new(TestFaults::default());
}

#[cfg(test)]
#[derive(Default)]
struct TestFaults {
    short_write: Option<usize>,
    fail_second_install: bool,
    fail_cleanup: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn faults(f: impl FnOnce(&mut TestFaults)) {
        TEST_FAULTS.with(|state| f(&mut state.borrow_mut()));
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "rtview-export-files-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn paths(dir: &TempDir) -> (PathBuf, PathBuf) {
        (dir.0.join("out.csv"), dir.0.join("out.json"))
    }

    #[test]
    fn sha256_matches_standard_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn overwrite_requires_explicit_authorization_and_pair_saves() {
        let d = TempDir::new();
        let (a, b) = paths(&d);
        fs::write(&a, b"old").unwrap();
        let i = inspect_pair(&a, &b).unwrap();
        assert_eq!(
            save_pair(i.clone(), b"new", b"side", OverwriteAuthorization::Deny)
                .unwrap_err()
                .to_string()
                .contains("确认覆盖"),
            true
        );
        save_pair(i, b"new", b"side", OverwriteAuthorization::Allow).unwrap();
        assert_eq!(fs::read(&a).unwrap(), b"new");
        assert_eq!(fs::read(&b).unwrap(), b"side");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_and_colliding_transaction_are_rejected() {
        use std::os::unix::fs::symlink;
        let d = TempDir::new();
        let (a, b) = paths(&d);
        let referent = d.0.join("real");
        fs::write(&referent, b"x").unwrap();
        symlink(&referent, &a).unwrap();
        assert!(matches!(
            inspect_pair(&a, &b),
            Err(ExportError::InvalidTarget(_))
        ));
        fs::remove_file(&a).unwrap();
        fs::create_dir(transaction_path(&d.0)).unwrap();
        assert!(matches!(
            inspect_pair(&a, &b),
            Err(ExportError::RecoveryRequired { .. })
        ));
    }

    #[test]
    fn second_install_failure_rolls_back_both_files() {
        let d = TempDir::new();
        let (a, b) = paths(&d);
        fs::write(&a, b"old-a").unwrap();
        fs::write(&b, b"old-b").unwrap();
        let i = inspect_pair(&a, &b).unwrap();
        faults(|f| f.fail_second_install = true);
        let error = save_pair(i, b"new-a", b"new-b", OverwriteAuthorization::Allow).unwrap_err();
        faults(|f| f.fail_second_install = false);
        assert!(
            error
                .to_string()
                .contains("injected second install failure")
        );
        assert_eq!(fs::read(&a).unwrap(), b"old-a");
        assert_eq!(fs::read(&b).unwrap(), b"old-b");
        assert!(!transaction_path(&d.0).exists());
    }

    #[test]
    fn short_stage_write_preserves_targets_and_reports_cleanup_failure() {
        let d = TempDir::new();
        let (a, b) = paths(&d);
        fs::write(&a, b"keep").unwrap();
        let i = inspect_pair(&a, &b).unwrap();
        faults(|f| f.short_write = Some(2));
        let error =
            save_pair(i, b"long payload", b"side", OverwriteAuthorization::Allow).unwrap_err();
        faults(|f| f.short_write = None);
        assert!(error.to_string().contains("injected disk full"));
        assert_eq!(fs::read(&a).unwrap(), b"keep");
        assert!(!transaction_path(&d.0).exists());

        let txn = transaction_path(&d.0);
        fs::create_dir(&txn).unwrap();
        fs::create_dir(txn.join("hostile-child")).unwrap();
        let inspection = inspect_pair(&a, &b).unwrap_err();
        assert!(matches!(inspection, ExportError::RecoveryRequired { .. }));
        assert!(matches!(remove_transaction(&txn), Err(_)));
    }

    #[test]
    fn successful_save_reports_commit_when_transaction_cleanup_fails() {
        let d = TempDir::new();
        let (a, b) = paths(&d);
        let i = inspect_pair(&a, &b).unwrap();
        faults(|f| f.fail_cleanup = true);
        let error = save_pair(i, b"saved", b"side", OverwriteAuthorization::Deny).unwrap_err();
        faults(|f| f.fail_cleanup = false);
        assert!(matches!(
            error,
            ExportError::CleanupFailed {
                outcome: ExportOutcome::Committed,
                ..
            }
        ));
        assert_eq!(fs::read(&a).unwrap(), b"saved");
        assert_eq!(fs::read(&b).unwrap(), b"side");
        assert_eq!(
            recover_pair(&d.0.join("out.csv"), &d.0.join("out.json")).unwrap(),
            RecoveryOutcome::CommittedCleanup
        );
    }

    #[test]
    fn explicit_recovery_rolls_back_and_corrupt_journal_fails_closed() {
        let d = TempDir::new();
        let (a, b) = paths(&d);
        fs::write(&a, b"old-a").unwrap();
        fs::write(&b, b"old-b").unwrap();
        let i = inspect_pair(&a, &b).unwrap();
        let txn = transaction_path(&d.0);
        fs::create_dir(&txn).unwrap();
        let sa = txn.join(FIRST_STAGE);
        let sb = txn.join(SECOND_STAGE);
        fs::write(&sa, b"new-a").unwrap();
        fs::write(&sb, b"new-b").unwrap();
        let ba = txn.join(FIRST_BACKUP);
        let bb = txn.join(SECOND_BACKUP);
        fs::rename(&a, &ba).unwrap();
        fs::hard_link(&sa, &a).unwrap();
        let j = Journal {
            committed: false,
            first_name: "out.csv".into(),
            second_name: "out.json".into(),
            first_old: i.first_snapshot,
            second_old: i.second_snapshot,
            first_new: identity_for(&sa).unwrap(),
            second_new: identity_for(&sb).unwrap(),
        };
        fs::rename(&b, &bb).unwrap();
        write_journal(&txn, &j).unwrap();
        assert_eq!(recover_pair(&a, &b).unwrap(), RecoveryOutcome::RolledBack);
        assert_eq!(fs::read(&a).unwrap(), b"old-a");
        assert_eq!(fs::read(&b).unwrap(), b"old-b");
        fs::create_dir(&txn).unwrap();
        fs::write(txn.join(JOURNAL), b"corrupt").unwrap();
        assert!(matches!(
            recover_pair(&a, &b),
            Err(ExportError::InvalidJournal { .. })
        ));
    }
}
