use std::{os::fd::OwnedFd, process::Stdio};

use super::*;
use tokio::{net::UnixListener, process::Command, time::timeout};

impl Offline {
    // Unprivileged socket activation: the client may read its executable and
    // libraries only. No journal, selection, configuration or token access.
    fn operator(&self) -> Command {
        let mut cmd = Command::new("setpriv");
        cmd.env_clear()
            .args([
                "--no-new-privs",
                "--landlock-access",
                "fs:read-file,write-file,read-dir",
                "--landlock-rule",
                "path-beneath:read-file:/usr/lib",
                "--landlock-rule",
            ])
            .arg(format!("path-beneath:read-file:{}", self.binary.display()))
            .arg(&self.binary)
            .kill_on_drop(true);
        cmd
    }

    async fn select(&self, job: Uuid, time: u64, error: Option<&str>) {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("operator.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let client = self
            .operator()
            .args(["agent", "offline", "select", "--socket"])
            .arg(&socket)
            .arg("--job-id")
            .arg(job.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (stream, _) = timeout(Duration::from_secs(10), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let stream = stream.into_std().unwrap();
        stream.set_nonblocking(false).unwrap();
        let mut agent = Command::new(&self.binary);
        agent
            .env_clear()
            .args(["agent", "offline", "handoff", "--journal"])
            .arg(&self.journal)
            .arg("--routes")
            .arg(&self.routes)
            .arg("--allow")
            .arg(&self.captured.selection_path)
            .env("LD_PRELOAD", &self.clock)
            .env("VELLUM_FIXTURE_CLOCK_UNIX_MS", time.to_string())
            .stdin(Stdio::from(OwnedFd::from(stream.try_clone().unwrap())))
            .stdout(Stdio::from(OwnedFd::from(stream)))
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let handler = agent.spawn().unwrap();
        drop(agent);
        let result = timeout(Duration::from_secs(10), handler.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        let response = timeout(Duration::from_secs(10), client.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        if let Some(error) = error {
            failed(&result, error);
            failed(&response, "offline submission not confirmed");
            assert!(response.stdout.is_empty());
        } else {
            assert!(result.status.success(), "{result:?}");
            assert_eq!(success(response), json!({"job_id":job, "submitted":true}));
        }
    }

    pub(super) async fn verify_callers(&self) {
        let before = self.expires - 1000;
        let after = self.expires + 1000;
        let scheduled = &self.interrupted;
        assert_ne!(self.captured.job, scheduled.job);
        assert_ne!(self.captured.attempt, scheduled.attempt);
        assert_ne!(self.captured.expected_serial, scheduled.expected_serial);
        for probe in [
            self.operator()
                .args(["agent", "status", "--journal"])
                .arg(&self.journal),
            self.operator()
                .args(["agent", "offline", "print", "--journal"])
                .arg(&self.journal)
                .arg("--routes")
                .arg(&self.routes)
                .arg("--request")
                .arg(&self.captured.selection_path),
        ] {
            failed(&probe.output().await.unwrap(), "Permission denied");
        }
        self.select(scheduled.job, before, Some("not on the operator allowlist"))
            .await;
        assert_eq!(fs::read_dir(&self.capture).unwrap().count(), 0);
        self.select(self.captured.job, before, None).await;
        let direct = async |time| {
            success(
                self.print(&scheduled.selection_path, time)
                    .output()
                    .await
                    .unwrap(),
            )
        };
        let entry = direct(before).await;
        assert_eq!(entry["attempt_id"], scheduled.attempt.to_string());
        assert_eq!(entry["started_unix_ms"], before);
        for work in [&self.captured, scheduled] {
            let path = self.capture.join(format!("{}.print", work.job));
            assert_eq!(fs::read(&path).unwrap(), work.expected_payload);
            fs::rename(&path, path.with_extension("saved")).unwrap();
        }
        self.select(self.captured.job, after, None).await;
        assert_eq!(entry, direct(after).await);
        assert_eq!(fs::read_dir(&self.capture).unwrap().count(), 2);
        assert!(
            fs::read_dir(&self.capture).unwrap().all(|file| file
                .unwrap()
                .path()
                .extension()
                .unwrap()
                == "saved")
        );
    }
}
