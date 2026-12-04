//! 极简音频播放：直接用 Windows MCI（winmm），WAV / MP3 都能放。
//!
//! 不引第三方的解码/输出依赖；字幕页只需要“从某个时间点播、暂停、取当前位置”。

#[cfg(windows)]
mod imp {
    use std::path::Path;

    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Media::Multimedia::{mciGetErrorStringW, mciSendStringW};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn err_text(code: u32) -> String {
        let mut buf = [0u16; 256];
        let ok = unsafe { mciGetErrorStringW(code, buf.as_mut_ptr(), buf.len() as u32) };
        if ok == 0 {
            return format!("MCI 错误 {code}");
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        String::from_utf16_lossy(&buf[..n])
    }

    fn call(cmd: &str) -> Result<String, String> {
        let w = wide(cmd);
        let mut buf = [0u16; 256];
        let rc = unsafe {
            mciSendStringW(
                w.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                std::ptr::null_mut::<std::ffi::c_void>() as HWND,
            )
        };
        if rc != 0 {
            return Err(err_text(rc));
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        Ok(String::from_utf16_lossy(&buf[..n]))
    }

    pub struct Player {
        alias: String,
    }

    impl Player {
        pub fn open(path: &Path) -> Result<Self, String> {
            let alias = format!("oqq{}", std::process::id());
            let _ = call(&format!("close {alias}"));
            let ty = match path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .as_deref()
            {
                Some("wav") => "waveaudio",
                _ => "mpegvideo",
            };
            let p = path.to_string_lossy().replace('"', "");
            call(&format!("open \"{p}\" type {ty} alias {alias}"))?;
            let _ = call(&format!("set {alias} time format milliseconds"));
            Ok(Self { alias })
        }

        fn q(&self, what: &str) -> Result<String, String> {
            call(&format!("status {} {what}", self.alias))
        }

        pub fn play_from(&self, secs: f64) -> Result<(), String> {
            let ms = (secs.max(0.0) * 1000.0).round() as u64;
            call(&format!("play {} from {ms}", self.alias)).map(|_| ())
        }

        pub fn pause(&self) {
            let _ = call(&format!("pause {}", self.alias));
        }

        pub fn stop(&self) {
            let _ = call(&format!("stop {}", self.alias));
            let _ = call(&format!("seek {} to 0", self.alias));
        }

        pub fn mode(&self) -> String {
            self.q("mode").unwrap_or_default()
        }

        pub fn position(&self) -> f64 {
            self.q("position")
                .ok()
                .and_then(|s| s.trim().parse::<f64>().ok())
                .unwrap_or(0.0)
                / 1000.0
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            let _ = call(&format!("close {}", self.alias));
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::Path;

    pub struct Player;

    impl Player {
        pub fn open(_path: &Path) -> Result<Self, String> {
            Err("当前平台暂不支持音频播放".into())
        }
        pub fn play_from(&self, _secs: f64) -> Result<(), String> {
            Ok(())
        }
        pub fn pause(&self) {}
        pub fn stop(&self) {}
        pub fn mode(&self) -> String {
            String::new()
        }
        pub fn position(&self) -> f64 {
            0.0
        }
    }
}

pub use imp::Player;
