//! `kotoyose-server.exe` のプロセス。Job に入れるので、見張り役が突然終わっても、CLI や裏のコマンドごと終わる。
use std::{
    io::{self, Read},
    os::windows::{io::AsHandle, process::CommandExt},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use kotoyose_runtime::windows_process::Job;

use crate::{log::Log, settings::Settings};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 終わるのを頼んでから、待つ長さ。サーバーは作業を止め、記録を閉じてから終わる。
pub const STOP_LIMIT: Duration = Duration::from_secs(15);

pub struct Server {
    child: Child,
    /// 閉じると、サーバーは終わる (`KOTOYOSE_STOP_WITH_STDIN`)。
    stdin: Option<ChildStdin>,
    job: Job,
    started: Instant,
}

impl Server {
    /// `file` は、`settings` を読んだ `host.env`。`work` は、フォルダを選ばない会話の作業フォルダになる。`installed` は、インストーラーで更新できるか。
    pub fn start(
        exe: &Path,
        work: &Path,
        file: &Path,
        settings: &Settings,
        installed: bool,
        log: Arc<Log>,
    ) -> io::Result<Self> {
        let job = Job::new()?;
        let (mut reader, writer) = io::pipe()?;
        let mut command = Command::new(exe);
        command
            .current_dir(work)
            .envs(settings.extra.iter().map(|(key, value)| (key, value)))
            .env("HOST", &settings.host)
            .env("PORT", settings.port.to_string())
            .env("KOTOYOSE_SETTINGS_FILE", file)
            .env("KOTOYOSE_SUPERVISED", "1")
            .env("KOTOYOSE_STOP_WITH_STDIN", "1")
            // 記録に色の制御文字を入れない。
            .env("NO_COLOR", "1")
            .env_remove("KOTOYOSE_SETUP_UPDATE")
            .stdin(Stdio::piped())
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .creation_flags(CREATE_NO_WINDOW);
        if installed {
            command.env("KOTOYOSE_SETUP_UPDATE", "1");
        }
        let mut child = command.spawn()?;
        // 書き口を持ち続けると、サーバーが終わっても読み終わらない。
        drop(command);
        if let Err(error) = job.assign(child.as_handle()) {
            let _ = child.kill();
            return Err(error);
        }
        std::thread::spawn(move || {
            let mut buffer = [0; 8192];
            while let Ok(count) = reader.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                log.write(&buffer[..count]);
            }
        });
        Ok(Self {
            stdin: child.stdin.take(),
            child,
            job,
            started: Instant::now(),
        })
    }

    pub fn ran(&self) -> Duration {
        self.started.elapsed()
    }

    /// 終わっていれば、その終了コード。
    pub fn exited(&mut self) -> io::Result<Option<Option<i32>>> {
        let status = self.child.try_wait()?;
        if status.is_some() {
            // 後に残った CLI やコマンドも、次を始める前に止める。
            self.job.kill();
        }
        Ok(status.map(|status| status.code()))
    }

    pub fn stop(mut self) {
        drop(self.stdin.take());
        let until = Instant::now() + STOP_LIMIT;
        while Instant::now() < until && matches!(self.child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.job.kill();
        let _ = self.child.wait();
    }
}
