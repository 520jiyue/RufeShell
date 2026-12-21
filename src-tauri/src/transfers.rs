use std::{
    collections::HashMap,
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::Instant,
};

use russh_sftp::protocol::OpenFlags;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::{Semaphore, SemaphorePermit},
};
use uuid::Uuid;

use crate::{
    domain::{
        AppError, ConflictPolicy, TransferConflict, TransferDirection, TransferStatus, TransferTask,
    },
    sessions::{validate_remote_path, SessionManager},
};

const CHUNK_SIZE: usize = 64 * 1024;
const PART_SUFFIX: &str = ".fps.part";
const MAX_CONCURRENT_TRANSFERS: usize = 4;

struct TransferRuntime {
    task: StdMutex<TransferTask>,
    paused: AtomicBool,
    cancelled: AtomicBool,
    has_partial: AtomicBool,
    verify_checksum: bool,
}

impl TransferRuntime {
    fn new(task: TransferTask, verify_checksum: bool) -> Self {
        Self {
            task: StdMutex::new(task),
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            has_partial: AtomicBool::new(false),
            verify_checksum,
        }
    }

    fn snapshot(&self) -> TransferTask {
        self.task.lock().expect("传输任务锁").clone()
    }

    async fn start<'a>(&self, semaphore: &'a Semaphore) -> Option<SemaphorePermit<'a>> {
        let permit = semaphore.acquire().await.ok()?;
        // A queued transfer can be paused, cancelled or requeued while waiting for a slot.
        let mut task = self.task.lock().expect("传输任务锁");
        if task.status != TransferStatus::Queued {
            return None;
        }
        task.status = TransferStatus::Running;
        task.revision += 1;
        Some(permit)
    }

    fn requeue(&self) -> bool {
        let mut task = self.task.lock().expect("传输任务锁");
        if !matches!(task.status, TransferStatus::Paused | TransferStatus::Failed) {
            return false;
        }
        self.paused.store(false, Ordering::Relaxed);
        self.cancelled.store(false, Ordering::Relaxed);
        task.status = TransferStatus::Queued;
        task.error = None;
        task.checksum_verified = None;
        task.checksum_detail = None;
        task.revision += 1;
        true
    }

    fn cancel(&self) {
        let mut task = self.task.lock().expect("传输任务锁");
        self.cancelled.store(true, Ordering::Relaxed);
        if matches!(
            task.status,
            TransferStatus::Queued | TransferStatus::Paused | TransferStatus::Failed
        ) {
            task.status = TransferStatus::Cancelled;
            task.error = None;
            task.revision += 1;
        }
    }

    fn record_checksum(&self, verified: Option<bool>, detail: String) -> Result<(), AppError> {
        let mut task = self.task.lock().expect("传输任务锁");
        task.checksum_verified = verified;
        task.checksum_detail = Some(detail);
        if verified == Some(false) {
            return Err(AppError::Validation(
                "SHA-256 校验失败，已保留原文件".into(),
            ));
        }
        Ok(())
    }
}

pub struct TransferManager {
    tasks: StdMutex<HashMap<String, Arc<TransferRuntime>>>,
    order: StdMutex<Vec<String>>,
    semaphore: Arc<Semaphore>,
}

impl Default for TransferManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TransferManager {
    pub fn new() -> Self {
        Self {
            tasks: StdMutex::new(HashMap::new()),
            order: StdMutex::new(Vec::new()),
            semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_TRANSFERS)),
        }
    }

    pub fn list(&self) -> Vec<TransferTask> {
        let tasks = self.tasks.lock().expect("传输列表锁");
        let order = self.order.lock().expect("传输顺序锁");
        order
            .iter()
            .rev()
            .filter_map(|id| tasks.get(id).map(|rt| rt.snapshot()))
            .collect()
    }

    pub async fn inspect_conflicts(
        &self,
        sessions: &SessionManager,
        session_id: &str,
        direction: TransferDirection,
        pairs: Vec<(String, String)>,
    ) -> Result<Vec<TransferConflict>, AppError> {
        let sftp = sessions.sftp_for(session_id).await?;
        let mut conflicts = Vec::new();

        for (local_path, remote_path) in pairs {
            validate_remote_path(&remote_path)?;
            let file_name = Path::new(&local_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_owned();

            match direction {
                TransferDirection::Upload => {
                    let local_meta = tokio::fs::metadata(&local_path).await?;
                    if local_meta.is_dir() {
                        continue;
                    }
                    let remote_meta = optional_remote_metadata(&sftp, &remote_path).await?;
                    let part_path = format!("{remote_path}{PART_SUFFIX}");
                    let part_meta = optional_remote_metadata(&sftp, &part_path).await?;
                    if remote_meta.is_some() || part_meta.is_some() {
                        conflicts.push(TransferConflict {
                            local_path,
                            remote_path,
                            file_name,
                            source_size: local_meta.len(),
                            target_exists: remote_meta.is_some(),
                            target_size: remote_meta.as_ref().and_then(|m| m.size).unwrap_or(0),
                            source_modified_at: local_meta
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map(|d| d.as_secs() as i64),
                            target_modified_at: remote_meta.and_then(|m| m.mtime).map(i64::from),
                            part_bytes: part_meta.and_then(|m| m.size).unwrap_or(0),
                        });
                    }
                }
                TransferDirection::Download => {
                    let remote_meta = sftp.metadata(&remote_path).await?;
                    if remote_meta.file_type().is_dir() {
                        continue;
                    }
                    let local = Path::new(&local_path);
                    let part_path = local_part_path(local);
                    if local.try_exists()? || part_path.try_exists()? {
                        let local_meta = tokio::fs::metadata(local).await.ok();
                        conflicts.push(TransferConflict {
                            local_path,
                            remote_path,
                            file_name,
                            source_size: remote_meta.size.unwrap_or(0),
                            target_exists: local_meta.is_some(),
                            target_size: local_meta.as_ref().map_or(0, |m| m.len()),
                            source_modified_at: remote_meta.mtime.map(i64::from),
                            target_modified_at: local_meta
                                .and_then(|m| m.modified().ok())
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map(|d| d.as_secs() as i64),
                            part_bytes: tokio::fs::metadata(part_path).await.map_or(0, |m| m.len()),
                        });
                    }
                }
            }
        }
        Ok(conflicts)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_file(
        &self,
        app: AppHandle,
        sessions: Arc<SessionManager>,
        session_id: String,
        direction: TransferDirection,
        local_path: String,
        remote_path: String,
        conflict_policy: ConflictPolicy,
        verify_checksum: bool,
    ) -> Result<TransferTask, AppError> {
        validate_remote_path(&remote_path)?;
        let file_name = Path::new(&local_path)
            .file_name()
            .and_then(|n| n.to_str())
            .or_else(|| remote_path.rsplit('/').next())
            .unwrap_or("file")
            .to_owned();

        let id = Uuid::new_v4().to_string();
        let task = TransferTask {
            id: id.clone(),
            revision: 0,
            session_id,
            direction,
            local_path,
            remote_path,
            file_name,
            total_bytes: 0,
            transferred_bytes: 0,
            speed_bps: 0,
            eta_seconds: None,
            status: TransferStatus::Queued,
            error: None,
            checksum_verified: None,
            checksum_detail: None,
            conflict_policy,
        };

        let runtime = Arc::new(TransferRuntime::new(task.clone(), verify_checksum));

        {
            let mut tasks = self.tasks.lock().expect("传输列表锁");
            check_destination(&tasks, &task)?;
            tasks.insert(id.clone(), runtime.clone());
            self.order.lock().expect("传输顺序锁").push(id);
        }

        emit_task(&app, &runtime);
        let semaphore = self.semaphore.clone();
        spawn_transfer_task(run_transfer(app, sessions, runtime, semaphore));
        Ok(task)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue_directory(
        &self,
        app: AppHandle,
        sessions: Arc<SessionManager>,
        session_id: String,
        direction: TransferDirection,
        local_dir: String,
        remote_dir: String,
        conflict_policy: ConflictPolicy,
        verify_checksum: bool,
    ) -> Result<Vec<TransferTask>, AppError> {
        validate_remote_path(&remote_dir)?;
        let sftp = sessions.sftp_for(&session_id).await?;
        let mut created = Vec::new();

        match direction {
            TransferDirection::Upload => {
                let root = PathBuf::from(&local_dir);
                if !root.is_dir() {
                    return Err(AppError::Validation("请选择有效的本地文件夹".into()));
                }
                let dir_name = root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| AppError::Validation("无效的文件夹名称".into()))?;
                let remote_root = format!("{}/{}", remote_dir.trim_end_matches('/'), dir_name);
                ensure_remote_dir(&sftp, &remote_root).await?;

                let mut stack = vec![(root, remote_root)];
                while let Some((curr_local, curr_remote)) = stack.pop() {
                    let mut entries = tokio::fs::read_dir(&curr_local).await?;
                    while let Some(entry) = entries.next_entry().await? {
                        let path = entry.path();
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let target_remote = format!("{curr_remote}/{name}");
                        let file_type = entry.file_type().await?;
                        if file_type.is_dir() {
                            ensure_remote_dir(&sftp, &target_remote).await?;
                            stack.push((path, target_remote));
                        } else if file_type.is_file() || (file_type.is_symlink() && path.is_file())
                        {
                            created.push(self.enqueue_file(
                                app.clone(),
                                sessions.clone(),
                                session_id.clone(),
                                TransferDirection::Upload,
                                path.to_string_lossy().into_owned(),
                                target_remote,
                                conflict_policy.clone(),
                                verify_checksum,
                            )?);
                        }
                    }
                }
            }
            TransferDirection::Download => {
                let remote_clean = remote_dir.trim_end_matches('/');
                let remote_clean = if remote_clean.is_empty() {
                    "/"
                } else {
                    remote_clean
                };
                let dir_name = remote_clean.rsplit('/').next().unwrap_or_default();
                let local_root = PathBuf::from(&local_dir).join(dir_name);
                tokio::fs::create_dir_all(&local_root).await?;

                let mut stack = vec![(remote_clean.to_owned(), local_root)];
                while let Some((curr_remote, curr_local)) = stack.pop() {
                    for entry in sftp.read_dir(&curr_remote).await? {
                        let name = entry.file_name();
                        if name == "." || name == ".." {
                            continue;
                        }
                        let mut components = Path::new(&name).components();
                        let safe_name = !name.contains('/')
                            && !name.contains('\\')
                            && !name.contains('\0')
                            && matches!(components.next(), Some(std::path::Component::Normal(_)))
                            && components.next().is_none();
                        if !safe_name {
                            return Err(AppError::Validation(format!("不安全的远端文件名：{name}")));
                        }
                        let child_remote = entry.path();
                        let child_local = curr_local.join(&name);
                        if entry.file_type().is_dir() {
                            tokio::fs::create_dir_all(&child_local).await?;
                            stack.push((child_remote, child_local));
                        } else {
                            created.push(self.enqueue_file(
                                app.clone(),
                                sessions.clone(),
                                session_id.clone(),
                                TransferDirection::Download,
                                child_local.to_string_lossy().into_owned(),
                                child_remote,
                                conflict_policy.clone(),
                                verify_checksum,
                            )?);
                        }
                    }
                }
            }
        }

        Ok(created)
    }

    pub fn pause(&self, app: &AppHandle, id: &str) -> Result<TransferTask, AppError> {
        let rt = self.get(id)?;
        {
            let mut task = rt.task.lock().expect("传输任务锁");
            match task.status {
                TransferStatus::Queued => {
                    task.status = TransferStatus::Paused;
                    task.revision += 1;
                }
                TransferStatus::Running => rt.paused.store(true, Ordering::Relaxed),
                _ => {}
            }
        }
        emit_task(app, &rt);
        Ok(rt.snapshot())
    }

    pub fn resume(
        &self,
        app: AppHandle,
        sessions: Arc<SessionManager>,
        id: &str,
    ) -> Result<TransferTask, AppError> {
        let tasks = self.tasks.lock().expect("传输列表锁");
        let rt = tasks
            .get(id)
            .cloned()
            .ok_or_else(|| AppError::Validation("传输任务不存在".into()))?;
        let task = rt.snapshot();
        if matches!(task.status, TransferStatus::Paused | TransferStatus::Failed) {
            check_destination(&tasks, &task)?;
        }
        let requeued = rt.requeue();
        drop(tasks);
        if requeued {
            emit_task(&app, &rt);
            let semaphore = self.semaphore.clone();
            spawn_transfer_task(run_transfer(app, sessions, rt.clone(), semaphore));
        }
        Ok(rt.snapshot())
    }

    pub fn cancel(&self, app: &AppHandle, id: &str) -> Result<TransferTask, AppError> {
        let rt = self.get(id)?;
        rt.cancel();
        let snap = rt.snapshot();
        emit_task(app, &rt);
        Ok(snap)
    }

    pub fn clear_finished(&self) -> Vec<TransferTask> {
        let mut tasks = self.tasks.lock().expect("传输列表锁");
        let mut order = self.order.lock().expect("传输顺序锁");
        order.retain(|id| {
            let keep = tasks.get(id).is_some_and(|rt| {
                matches!(
                    rt.snapshot().status,
                    TransferStatus::Queued | TransferStatus::Running | TransferStatus::Paused
                )
            });
            if !keep {
                tasks.remove(id);
            }
            keep
        });
        order
            .iter()
            .rev()
            .filter_map(|id| tasks.get(id).map(|rt| rt.snapshot()))
            .collect()
    }

    fn get(&self, id: &str) -> Result<Arc<TransferRuntime>, AppError> {
        self.tasks
            .lock()
            .expect("传输列表锁")
            .get(id)
            .cloned()
            .ok_or_else(|| AppError::Validation("传输任务不存在".into()))
    }
}

// The task map stays locked through registration or requeue. Only overwrite and resume
// can reuse a pre-existing part file. Other new transfers open their parts exclusively.
fn check_destination(
    tasks: &HashMap<String, Arc<TransferRuntime>>,
    task: &TransferTask,
) -> Result<(), AppError> {
    for (id, runtime) in tasks {
        if id == &task.id {
            continue;
        }
        let other = runtime.task.lock().expect("传输任务锁");
        if !matches!(
            other.status,
            TransferStatus::Queued | TransferStatus::Running | TransferStatus::Paused
        ) {
            continue;
        }
        let same_target = match (&task.direction, &other.direction) {
            (TransferDirection::Download, TransferDirection::Download) => {
                Path::new(&task.local_path) == Path::new(&other.local_path)
            }
            (TransferDirection::Upload, TransferDirection::Upload) => {
                task.session_id == other.session_id && task.remote_path == other.remote_path
            }
            _ => false,
        };
        if same_target {
            return Err(AppError::Validation(
                "已有传输任务正在使用此目标文件".into(),
            ));
        }
    }
    Ok(())
}

async fn optional_remote_metadata(
    sftp: &russh_sftp::client::SftpSession,
    path: &str,
) -> Result<Option<russh_sftp::protocol::FileAttributes>, AppError> {
    match sftp.metadata(path).await {
        Ok(meta) => Ok(Some(meta)),
        Err(russh_sftp::client::error::Error::Status(status))
            if status.status_code == russh_sftp::protocol::StatusCode::NoSuchFile =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

async fn ensure_remote_dir(
    sftp: &russh_sftp::client::SftpSession,
    path: &str,
) -> Result<(), AppError> {
    if !sftp.try_exists(path).await? {
        sftp.create_dir(path).await?;
    }
    Ok(())
}

fn emit_task(app: &AppHandle, rt: &TransferRuntime) {
    let _ = app.emit("transfer-event", rt.snapshot());
}

fn spawn_transfer_task<F>(future: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    tauri::async_runtime::spawn(future);
}

async fn run_transfer(
    app: AppHandle,
    sessions: Arc<SessionManager>,
    rt: Arc<TransferRuntime>,
    semaphore: Arc<Semaphore>,
) {
    let Some(_permit) = rt.start(&semaphore).await else {
        return;
    };
    emit_task(&app, &rt);

    let snap = rt.snapshot();
    let result = match snap.direction {
        TransferDirection::Upload => execute_upload(&app, &sessions, &rt).await,
        TransferDirection::Download => execute_download(&app, &sessions, &rt).await,
    };

    let mut cleanup_part = None;
    match result {
        Ok(final_status) => {
            let mut guard = rt.task.lock().expect("传输任务锁");
            let cancelled_during_pause =
                final_status == TransferStatus::Paused && rt.cancelled.load(Ordering::Relaxed);
            guard.status = if cancelled_during_pause {
                TransferStatus::Cancelled
            } else {
                final_status
            };
            guard.revision += 1;
            guard.speed_bps = 0;
            guard.eta_seconds = None;
            if cancelled_during_pause && rt.has_partial.load(Ordering::Relaxed) {
                cleanup_part = Some((
                    guard.direction.clone(),
                    guard.local_path.clone(),
                    guard.remote_path.clone(),
                ));
            }
        }
        Err(err) => {
            if matches!(err, AppError::Sftp(_)) {
                sessions.invalidate_sftp(&snap.session_id).await;
            }
            let mut guard = rt.task.lock().expect("传输任务锁");
            guard.revision += 1;
            guard.status = if rt.cancelled.load(Ordering::Relaxed) {
                TransferStatus::Cancelled
            } else if rt.paused.load(Ordering::Relaxed) {
                TransferStatus::Paused
            } else {
                TransferStatus::Failed
            };
            guard.speed_bps = 0;
            guard.eta_seconds = None;
            if guard.status == TransferStatus::Failed {
                guard.error = Some(err.to_string());
            }
        }
    }
    if let Some((direction, local_path, remote_path)) = cleanup_part {
        match direction {
            TransferDirection::Download => {
                let _ = tokio::fs::remove_file(local_part_path(Path::new(&local_path))).await;
            }
            TransferDirection::Upload => {
                if let Ok(sftp) = sessions.sftp_for(&snap.session_id).await {
                    let _ = sftp
                        .remove_file(&format!("{remote_path}{PART_SUFFIX}"))
                        .await;
                }
            }
        }
    }
    emit_task(&app, &rt);
}

async fn execute_upload(
    app: &AppHandle,
    sessions: &SessionManager,
    rt: &TransferRuntime,
) -> Result<TransferStatus, AppError> {
    let snap = rt.snapshot();
    let sftp = sessions.sftp_for(&snap.session_id).await?;
    let local_meta = tokio::fs::metadata(&snap.local_path).await?;
    if !local_meta.is_file() {
        return Err(AppError::Validation("只能上传普通文件".into()));
    }
    let total = local_meta.len();
    {
        rt.task.lock().expect("传输任务锁").total_bytes = total;
    }

    let mut target_remote = snap.remote_path.clone();
    let mut target = optional_remote_metadata(&sftp, &target_remote).await?;
    let mut part =
        optional_remote_metadata(&sftp, &format!("{target_remote}{PART_SUFFIX}")).await?;
    let resume = rt.has_partial.load(Ordering::Relaxed)
        || matches!(snap.conflict_policy, ConflictPolicy::Resume);
    if target.is_some() || (!resume && part.is_some()) {
        match snap.conflict_policy {
            ConflictPolicy::Skip => return Ok(TransferStatus::Completed),
            ConflictPolicy::Rename => {
                target_remote = next_remote_name(&sftp, &target_remote).await?;
                target = None;
                part = None;
                rt.task.lock().expect("传输任务锁").remote_path = target_remote.clone();
            }
            ConflictPolicy::Ask => {
                return Err(AppError::Validation("远端目标已存在，未执行覆盖".into()));
            }
            ConflictPolicy::Overwrite | ConflictPolicy::Resume => {}
        }
    }

    if target.is_some_and(|meta| meta.file_type().is_dir()) {
        return Err(AppError::Validation("不能用文件覆盖远端目录".into()));
    }
    let part_remote = format!("{target_remote}{PART_SUFFIX}");
    let resume_offset = part
        .as_ref()
        .and_then(|meta| meta.size)
        .filter(|&size| resume && size < total)
        .unwrap_or(0);

    let mut local_file = tokio::fs::File::open(&snap.local_path).await?;
    let mut remote_file = if resume_offset > 0 {
        local_file.seek(SeekFrom::Start(resume_offset)).await?;
        let mut f = sftp.open_with_flags(&part_remote, OpenFlags::WRITE).await?;
        f.seek(SeekFrom::Start(resume_offset)).await?;
        f
    } else {
        if part.is_some() {
            sftp.remove_file(&part_remote).await?;
        }
        sftp.open_with_flags(
            &part_remote,
            OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
        )
        .await?
    };

    rt.has_partial.store(true, Ordering::Relaxed);
    let mut transferred = resume_offset;
    let started = Instant::now();
    let mut last_emit = Instant::now();
    let mut emitted_progress = false;
    let mut buf = vec![0u8; CHUNK_SIZE];

    loop {
        if rt.cancelled.load(Ordering::Relaxed) {
            let _ = remote_file.close().await;
            let _ = sftp.remove_file(&part_remote).await;
            return Ok(TransferStatus::Cancelled);
        }
        if rt.paused.load(Ordering::Relaxed) {
            let _ = remote_file.close().await;
            return Ok(TransferStatus::Paused);
        }

        let n = local_file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        remote_file.write_all(&buf[..n]).await?;
        transferred += n as u64;

        if !emitted_progress || last_emit.elapsed().as_millis() >= 120 {
            update_progress(rt, transferred, total, resume_offset, started);
            emit_task(app, rt);
            emitted_progress = true;
            last_emit = Instant::now();
        }
    }

    update_progress(rt, transferred, total, resume_offset, started);
    emit_task(app, rt);

    remote_file.close().await?;

    if transferred != total {
        return Err(AppError::Io("上传期间源文件大小发生变化".into()));
    }

    if rt.verify_checksum {
        let local_hash = sha256_local_file(&snap.local_path).await?;
        let (verified, detail) =
            verify_remote_sha256(sessions, &snap.session_id, &part_remote, &local_hash).await;
        rt.record_checksum(verified, detail)?;
    }

    if rt.cancelled.load(Ordering::Relaxed) {
        let _ = sftp.remove_file(&part_remote).await;
        return Ok(TransferStatus::Cancelled);
    }
    if rt.paused.load(Ordering::Relaxed) {
        return Ok(TransferStatus::Paused);
    }
    commit_upload(&sftp, &part_remote, &target_remote, &snap.conflict_policy).await?;
    Ok(TransferStatus::Completed)
}

async fn execute_download(
    app: &AppHandle,
    sessions: &SessionManager,
    rt: &TransferRuntime,
) -> Result<TransferStatus, AppError> {
    let snap = rt.snapshot();
    let sftp = sessions.sftp_for(&snap.session_id).await?;
    let remote_meta = sftp.metadata(&snap.remote_path).await?;
    if remote_meta.file_type().is_dir() {
        return Err(AppError::Validation("目录请使用目录下载".into()));
    }
    let total = remote_meta.size.unwrap_or(0);
    {
        rt.task.lock().expect("传输任务锁").total_bytes = total;
    }

    let resume = rt.has_partial.load(Ordering::Relaxed)
        || matches!(snap.conflict_policy, ConflictPolicy::Resume);
    let Some(target_local) =
        download_target(Path::new(&snap.local_path), &snap.conflict_policy, resume)?
    else {
        return Ok(TransferStatus::Completed);
    };
    rt.task.lock().expect("传输任务锁").local_path = target_local.to_string_lossy().into_owned();

    if let Some(parent) = target_local.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let part_local = local_part_path(&target_local);
    let mut resume_offset = 0u64;
    if resume && part_local.try_exists()? {
        let part_len = tokio::fs::metadata(&part_local).await?.len();
        if part_len < total {
            resume_offset = part_len;
        }
    }

    let mut remote_file = sftp.open(&snap.remote_path).await?;
    if resume_offset > 0 {
        remote_file.seek(SeekFrom::Start(resume_offset)).await?;
    }

    let mut local_file = if resume_offset > 0 {
        let mut f = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&part_local)
            .await?;
        f.seek(SeekFrom::Start(resume_offset)).await?;
        f
    } else if resume || matches!(snap.conflict_policy, ConflictPolicy::Overwrite) {
        tokio::fs::File::create(&part_local).await?
    } else {
        tokio::fs::File::create_new(&part_local).await?
    };

    rt.has_partial.store(true, Ordering::Relaxed);
    let mut transferred = resume_offset;
    let started = Instant::now();
    let mut last_emit = Instant::now();
    let mut emitted_progress = false;
    let mut buf = vec![0u8; CHUNK_SIZE];

    loop {
        if rt.cancelled.load(Ordering::Relaxed) {
            let _ = local_file.flush().await;
            drop(local_file);
            let _ = tokio::fs::remove_file(&part_local).await;
            return Ok(TransferStatus::Cancelled);
        }
        if rt.paused.load(Ordering::Relaxed) {
            let _ = local_file.flush().await;
            return Ok(TransferStatus::Paused);
        }

        let n = remote_file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        local_file.write_all(&buf[..n]).await?;
        transferred += n as u64;

        if !emitted_progress || last_emit.elapsed().as_millis() >= 120 {
            update_progress(rt, transferred, total, resume_offset, started);
            emit_task(app, rt);
            emitted_progress = true;
            last_emit = Instant::now();
        }
    }

    update_progress(rt, transferred, total, resume_offset, started);
    emit_task(app, rt);

    local_file.flush().await?;
    drop(local_file);
    let _ = remote_file.close().await;

    if remote_meta
        .size
        .is_some_and(|expected| transferred != expected)
    {
        return Err(AppError::Sftp("下载字节数与远端文件大小不一致".into()));
    }

    if rt.verify_checksum {
        let local_hash = sha256_local_file(&part_local.to_string_lossy()).await?;
        let (verified, detail) =
            verify_remote_sha256(sessions, &snap.session_id, &snap.remote_path, &local_hash).await;
        rt.record_checksum(verified, detail)?;
    }

    if rt.cancelled.load(Ordering::Relaxed) {
        let _ = tokio::fs::remove_file(&part_local).await;
        return Ok(TransferStatus::Cancelled);
    }
    if rt.paused.load(Ordering::Relaxed) {
        return Ok(TransferStatus::Paused);
    }
    commit_download(&part_local, &target_local, &snap.conflict_policy).await?;
    Ok(TransferStatus::Completed)
}

fn update_progress(
    rt: &TransferRuntime,
    transferred: u64,
    total: u64,
    start_offset: u64,
    started: Instant,
) {
    let elapsed = started.elapsed().as_secs_f64().max(0.05);
    let delta = transferred.saturating_sub(start_offset) as f64;
    let speed = (delta / elapsed) as u64;
    let remaining = total.saturating_sub(transferred);
    let eta = remaining.checked_div(speed);

    let mut guard = rt.task.lock().expect("传输任务锁");
    guard.revision += 1;
    guard.transferred_bytes = transferred;
    guard.speed_bps = speed;
    guard.eta_seconds = eta;
}

async fn commit_upload(
    sftp: &russh_sftp::client::SftpSession,
    part: &str,
    target: &str,
    policy: &ConflictPolicy,
) -> Result<(), AppError> {
    if !matches!(policy, ConflictPolicy::Overwrite | ConflictPolicy::Resume) {
        if sftp.try_exists(target).await? {
            return Err(AppError::Validation("远端目标已存在，未执行覆盖".into()));
        }
        sftp.rename(part, target).await?;
        return Ok(());
    }
    if sftp.posix_rename(part, target).await? {
        return Ok(());
    }
    // SFTP v3 rename cannot replace an existing file. Keep the previous copy until commit.
    let Some(existing) = optional_remote_metadata(sftp, target).await? else {
        sftp.rename(part, target).await?;
        return Ok(());
    };
    if existing.file_type().is_dir() {
        return Err(AppError::Validation("不能用文件覆盖远端目录".into()));
    }
    let backup = format!("{target}.{}.bak", Uuid::new_v4().simple());
    sftp.rename(target, &backup).await?;
    if let Err(error) = sftp.rename(part, target).await {
        if let Err(restore) = sftp.rename(&backup, target).await {
            return Err(AppError::Sftp(format!(
                "替换失败：{error}，还原失败：{restore}，原文件备份在 {backup}"
            )));
        }
        return Err(error.into());
    }
    sftp.remove_file(&backup)
        .await
        .map_err(|error| AppError::Sftp(format!("文件已上传，清理备份 {backup} 失败：{error}")))
}

async fn commit_download(
    part: &Path,
    target: &Path,
    policy: &ConflictPolicy,
) -> Result<(), AppError> {
    if !matches!(policy, ConflictPolicy::Overwrite | ConflictPolicy::Resume)
        && target.try_exists()?
    {
        return Err(AppError::Validation("本地目标已存在，未执行覆盖".into()));
    }
    // The part file is a sibling. Rename replaces the destination without deleting it first.
    tokio::fs::rename(part, target).await?;
    Ok(())
}

async fn next_remote_name(
    sftp: &russh_sftp::client::SftpSession,
    path: &str,
) -> Result<String, AppError> {
    let filename = path.rsplit('/').next().unwrap_or_default();
    let dir = &path[..path.len() - filename.len()];
    let (stem, ext) = match filename.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, Some(e)),
        _ => (filename, None),
    };
    for index in 1..=999 {
        let candidate_name = match ext {
            Some(e) => format!("{stem} ({index}).{e}"),
            None => format!("{stem} ({index})"),
        };
        let candidate = format!("{dir}{candidate_name}");
        if !sftp.try_exists(&candidate).await?
            && !sftp.try_exists(format!("{candidate}{PART_SUFFIX}")).await?
        {
            return Ok(candidate);
        }
    }
    Err(AppError::Validation("无法生成不冲突的文件名".into()))
}

fn local_part_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(PART_SUFFIX);
    PathBuf::from(name)
}

fn download_target(
    path: &Path,
    policy: &ConflictPolicy,
    resume: bool,
) -> Result<Option<PathBuf>, AppError> {
    let conflict = path.try_exists()? || (!resume && local_part_path(path).try_exists()?);
    if !conflict {
        return Ok(Some(path.to_owned()));
    }
    match policy {
        ConflictPolicy::Skip => return Ok(None),
        ConflictPolicy::Ask => {
            return Err(AppError::Validation("本地目标已存在，未执行覆盖".into()))
        }
        ConflictPolicy::Overwrite | ConflictPolicy::Resume if path.is_dir() => {
            return Err(AppError::Validation("不能用文件覆盖本地目录".into()));
        }
        ConflictPolicy::Overwrite | ConflictPolicy::Resume => return Ok(Some(path.to_owned())),
        ConflictPolicy::Rename => {}
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|e| e.to_str());
    for index in 1..=999 {
        let name = match ext {
            Some(e) => format!("{stem} ({index}).{e}"),
            None => format!("{stem} ({index})"),
        };
        let candidate = parent.join(name);
        if !candidate.try_exists()? && !local_part_path(&candidate).try_exists()? {
            return Ok(Some(candidate));
        }
    }
    Err(AppError::Validation("无法生成不冲突的文件名".into()))
}

async fn sha256_local_file(path: &str) -> Result<String, AppError> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || -> Result<String, AppError> {
        let mut file = std::fs::File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = std::io::Read::read(&mut file, &mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let digest = hasher.finalize();
        Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
    })
    .await
    .map_err(|err| AppError::Io(err.to_string()))?
}

async fn verify_remote_sha256(
    sessions: &SessionManager,
    session_id: &str,
    remote_path: &str,
    local_hash: &str,
) -> (Option<bool>, String) {
    let escaped = remote_path.replace('\'', "'\\''");
    let cmd = format!("sha256sum '{escaped}' 2>/dev/null || shasum -a 256 '{escaped}' 2>/dev/null");
    match sessions.exec_command(session_id, &cmd).await {
        Ok(output) => {
            if let Some(remote_hash) = output.split_whitespace().next() {
                if remote_hash.len() == 64 {
                    let matched = remote_hash.eq_ignore_ascii_case(local_hash);
                    return (
                        Some(matched),
                        format!(
                            "SHA-256 {}",
                            if matched {
                                format!("校验通过 ({}…)", &local_hash[..10])
                            } else {
                                "不一致".to_owned()
                            }
                        ),
                    );
                }
            }
            (
                None,
                format!("本地 SHA-256: {}…（远端无校验工具）", &local_hash[..10]),
            )
        }
        Err(_) => (None, format!("本地 SHA-256: {}…", &local_hash[..10])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    fn runtime(status: TransferStatus) -> TransferRuntime {
        TransferRuntime::new(
            TransferTask {
                id: "transfer".into(),
                revision: 0,
                session_id: "session".into(),
                direction: TransferDirection::Download,
                local_path: "file.txt".into(),
                remote_path: "/file.txt".into(),
                file_name: "file.txt".into(),
                total_bytes: 0,
                transferred_bytes: 0,
                speed_bps: 0,
                eta_seconds: None,
                status,
                error: None,
                checksum_verified: None,
                checksum_detail: None,
                conflict_policy: ConflictPolicy::Rename,
            },
            true,
        )
    }

    #[test]
    fn paused_download_reserves_its_part_across_sessions() {
        let active = Arc::new(runtime(TransferStatus::Paused));
        let mut task = active.snapshot();
        let tasks = HashMap::from([(task.id.clone(), active.clone())]);
        assert!(check_destination(&tasks, &task).is_ok());
        task.id = "second".into();
        task.session_id = "another session".into();
        assert!(check_destination(&tasks, &task).is_err());
        task.conflict_policy = ConflictPolicy::Rename;
        assert!(check_destination(&tasks, &task).is_err());
        active.cancel();
        assert!(check_destination(&tasks, &task).is_ok());
    }

    #[tokio::test]
    async fn cancellation_prevents_queued_and_failed_tasks_from_starting() {
        let semaphore = Semaphore::new(1);
        for status in [
            TransferStatus::Queued,
            TransferStatus::Failed,
            TransferStatus::Paused,
        ] {
            let rt = runtime(status);
            rt.cancel();
            assert!(rt.start(&semaphore).await.is_none());
            assert!(!rt.requeue());
            assert_eq!(rt.snapshot().status, TransferStatus::Cancelled);
        }
    }

    #[tokio::test]
    async fn retry_claims_one_worker_and_preserves_the_conflict_choice() {
        let semaphore = Semaphore::new(2);
        let rt = runtime(TransferStatus::Failed);
        assert!(rt.record_checksum(Some(false), "mismatch".into()).is_err());
        assert!(rt.requeue());
        assert!(!rt.requeue());
        let queued = rt.snapshot();
        assert_eq!(queued.checksum_verified, None);
        assert!(matches!(queued.conflict_policy, ConflictPolicy::Rename));
        let _permit = rt.start(&semaphore).await.unwrap();
        assert!(rt.start(&semaphore).await.is_none());
        assert!(rt.snapshot().revision > queued.revision);
    }

    #[tokio::test]
    async fn cancelled_waiter_releases_its_slot_without_starting() {
        let manager = TransferManager::new();
        let slots = &manager.semaphore;
        let busy = slots
            .acquire_many(MAX_CONCURRENT_TRANSFERS as u32)
            .await
            .unwrap();
        let rt = runtime(TransferStatus::Queued);
        let mut waiting = std::pin::pin!(rt.start(slots));
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("transfer started while all slots were busy"),
            _ = tokio::task::yield_now() => {}
        }
        rt.cancel();
        drop(busy);
        assert!(waiting.await.is_none());
        assert_eq!(rt.snapshot().status, TransferStatus::Cancelled);
        assert_eq!(slots.available_permits(), MAX_CONCURRENT_TRANSFERS);
    }

    #[test]
    fn partial_only_conflicts_honor_skip_rename_and_resume() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file.txt");
        std::fs::write(local_part_path(&target), b"incomplete").unwrap();
        std::fs::write(dir.path().join("file (1).txt.fps.part"), b"other").unwrap();
        assert_eq!(
            download_target(&target, &ConflictPolicy::Skip, false).unwrap(),
            None
        );
        assert!(download_target(&target, &ConflictPolicy::Ask, false).is_err());
        assert_eq!(
            download_target(&target, &ConflictPolicy::Rename, false).unwrap(),
            Some(dir.path().join("file (2).txt"))
        );
        assert_eq!(
            download_target(&target, &ConflictPolicy::Resume, true).unwrap(),
            Some(target)
        );
    }

    #[tokio::test]
    async fn sftp_v3_restores_existing_target_when_replacement_fails() {
        use russh_sftp::protocol::{Attrs, FileAttributes, Status, StatusCode};

        struct TestServer(Arc<StdMutex<HashMap<String, String>>>);

        impl russh_sftp::server::Handler for TestServer {
            type Error = StatusCode;

            fn unimplemented(&self) -> Self::Error {
                StatusCode::OpUnsupported
            }

            async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
                if !self.0.lock().unwrap().contains_key(&path) {
                    return Err(StatusCode::NoSuchFile);
                }
                let mut attrs = FileAttributes::default();
                attrs.set_regular(true);
                Ok(Attrs { id, attrs })
            }

            async fn rename(
                &mut self,
                id: u32,
                from: String,
                to: String,
            ) -> Result<Status, StatusCode> {
                if from == "file.fps.part" {
                    return Err(StatusCode::PermissionDenied);
                }
                let mut files = self.0.lock().unwrap();
                let content = files.remove(&from).ok_or(StatusCode::NoSuchFile)?;
                files.insert(to, content);
                Ok(Status {
                    id,
                    status_code: StatusCode::Ok,
                    error_message: String::new(),
                    language_tag: String::new(),
                })
            }
        }

        let original = HashMap::from([
            ("file".to_owned(), "original".to_owned()),
            ("file.fps.part".to_owned(), "new".to_owned()),
        ]);
        let files = Arc::new(StdMutex::new(original.clone()));
        let (client, server) = tokio::io::duplex(4096);
        russh_sftp::server::run(server, TestServer(files.clone())).await;
        let sftp = russh_sftp::client::SftpSession::new(client).await.unwrap();
        let result =
            commit_upload(&sftp, "file.fps.part", "file", &ConflictPolicy::Overwrite).await;
        assert!(matches!(result, Err(AppError::Sftp(_))));
        assert_eq!(*files.lock().unwrap(), original);
    }

    #[tokio::test]
    async fn download_replaces_only_on_success_and_with_permission() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file.txt");
        let part = local_part_path(&target);
        std::fs::write(&target, b"original").unwrap();
        assert!(commit_download(&part, &target, &ConflictPolicy::Overwrite)
            .await
            .is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        std::fs::write(&part, b"new").unwrap();
        assert!(commit_download(&part, &target, &ConflictPolicy::Rename)
            .await
            .is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        commit_download(&part, &target, &ConflictPolicy::Overwrite)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!part.exists());
    }

    #[test]
    fn spawn_transfer_task_succeeds_outside_tokio_runtime() {
        assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "test must run outside a Tokio runtime to mirror non-Tokio threads"
        );
        let (tx, rx) = mpsc::channel();
        spawn_transfer_task(async move {
            let _ = tx.send(true);
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true));
    }
}
