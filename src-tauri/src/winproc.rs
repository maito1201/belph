//! Windows でのプロセスの扱い。Unix のプロセスグループ・シグナル・proc_pidpath に当たるもの

use std::io;
use std::os::windows::io::RawHandle;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};

/// 強制終了させたプロセスに付ける終了コード
const KILLED_EXIT_CODE: u32 = 1;

/// プロセスと、それが後から起こす子孫をまとめたもの。kill で全部を止める
pub struct Job(HANDLE);

// SAFETY: ジョブのハンドルはどのスレッドから使ってもよい
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    /// 起動した直後のプロセスをジョブに入れる。入れた後に生まれた子孫は自動で同じジョブに入る
    pub fn around(process: RawHandle) -> io::Result<Job> {
        // SAFETY: 名前も属性も無いジョブを作るだけ。戻り値の null を確かめている
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Job(handle);
        // SAFETY: job.0 は上で作った有効なジョブ、process は呼び出し側が持つ生きたプロセスのハンドル
        if unsafe { AssignProcessToJobObject(job.0, process as HANDLE) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// ジョブの中のプロセスを全部止める
    pub fn kill(&self) {
        // SAFETY: self.0 は Drop まで有効なジョブのハンドル
        if unsafe { TerminateJobObject(self.0, KILLED_EXIT_CODE) } == 0 {
            log::warn!("ジョブのプロセスを止められませんでした: {}", io::Error::last_os_error());
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: self.0 は自分で作ったハンドルで、ここでだけ閉じる
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// OpenProcess で開いたハンドル。捨てる時に閉じる
struct Process(HANDLE);

impl Process {
    fn open(pid: u32, access: u32) -> io::Result<Process> {
        // SAFETY: pid と権限を渡すだけ。戻り値の null を確かめている
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Process(handle))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: self.0 は open で得たハンドルで、ここでだけ閉じる
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// pid のプロセスを止める（子孫は止めない）
pub fn terminate(pid: u32) -> io::Result<()> {
    let process = Process::open(pid, PROCESS_TERMINATE)?;
    // SAFETY: process.0 は PROCESS_TERMINATE で開いた有効なハンドル
    if unsafe { TerminateProcess(process.0, KILLED_EXIT_CODE) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// プロセスの実行ファイルのパス。分からなければ None
pub fn executable_path(pid: u32) -> Option<PathBuf> {
    let process = Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let mut buf = vec![0u16; 4096];
    let mut len = buf.len() as u32;
    // SAFETY: buf の長さを len で渡しており、書かれた文字数（len）だけを読む
    if unsafe { QueryFullProcessImageNameW(process.0, 0, buf.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::time::{Duration, Instant};

    fn alive(pid: u32) -> bool {
        Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).is_ok_and(|p| {
            let mut code = 0u32;
            // SAFETY: p.0 は有効なハンドル、code は書き込み先
            unsafe { windows_sys::Win32::System::Threading::GetExitCodeProcess(p.0, &mut code) != 0 && code == 259 }
        })
    }

    /// 実行役を止めた時、claude が起こしたツール（孫のプロセス）も止まること
    #[test]
    fn killing_a_job_stops_the_process_and_its_descendants() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        // 親（powershell）が子（ping）を起こし、子の pid を書いてから待ち続ける
        let script = format!("$p = Start-Process ping -ArgumentList '-n','120','127.0.0.1' -PassThru -WindowStyle Hidden; Set-Content -Path '{}' -Value $p.Id; Wait-Process -Id $p.Id", pid_file.display());
        let mut parent = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &script]).creation_flags(crate::env::CREATE_NO_WINDOW).spawn().unwrap();
        let job = Job::around(parent.as_raw_handle()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let child_pid = loop {
            if let Some(pid) = std::fs::read_to_string(&pid_file).ok().and_then(|s| s.trim().parse::<u32>().ok()) {
                break pid;
            }
            assert!(Instant::now() < deadline, "子プロセスが起きなかった");
            std::thread::sleep(Duration::from_millis(100));
        };
        assert!(alive(child_pid), "止める前は子が動いている");
        assert_eq!(executable_path(child_pid).unwrap().file_name().unwrap().to_ascii_lowercase(), "ping.exe");

        job.kill();
        parent.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive(child_pid) {
            assert!(Instant::now() < deadline, "子プロセスが残った");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    fn terminate_stops_one_process_and_reports_a_missing_one() {
        let mut p = std::process::Command::new("ping").args(["-n", "120", "127.0.0.1"]).stdout(std::process::Stdio::null()).creation_flags(crate::env::CREATE_NO_WINDOW).spawn().unwrap();
        terminate(p.id()).unwrap();
        assert_eq!(p.wait().unwrap().code(), Some(KILLED_EXIT_CODE as i32));
        assert_eq!(executable_path(std::process::id()).unwrap().canonicalize().unwrap(), std::env::current_exe().unwrap().canonicalize().unwrap());
    }
}
