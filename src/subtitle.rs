//! 字幕 / 波形编辑器底座：SRT 读写 + WAV/MP3 波形峰值。
//!
//! 波形只保留降采样后的峰值（默认 1200 个桶），不把整首歌解码进内存：
//! 一边解码一边按 512 个采样点取最大值，最后再归一到 0–1。

use std::io::BufReader;
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub(crate) struct Cue {
    /// 秒
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Clone, Default)]
pub(crate) struct Doc {
    pub path: Option<PathBuf>,
    pub cues: Vec<Cue>,
    pub dirty: bool,
}

impl Doc {
    pub(crate) fn load(path: &Path) -> Result<Doc, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| format!("读不了：{e}"))?;
        let cues = parse_srt(&raw);
        if cues.is_empty() {
            return Err("没解析出字幕条目".into());
        }
        Ok(Doc {
            path: Some(path.to_path_buf()),
            cues,
            dirty: false,
        })
    }

    pub(crate) fn save(&mut self, path: &Path) -> Result<(), String> {
        std::fs::write(path, to_srt(&self.cues)).map_err(|e| format!("写不了：{e}"))?;
        self.path = Some(path.to_path_buf());
        self.dirty = false;
        Ok(())
    }
}

/// 解析 SRT。容忍 BOM、CRLF、空行、序号缺失。
pub(crate) fn parse_srt(raw: &str) -> Vec<Cue> {
    let text = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut cues = Vec::new();
    for block in text.split("\n\n") {
        let lines: Vec<&str> = block.lines().map(str::trim_end).collect();
        let Some(pos) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let Some((a, b)) = lines[pos].split_once("-->") else {
            continue;
        };
        let (Some(start), Some(end)) = (parse_time(a), parse_time(b)) else {
            continue;
        };
        let text = lines[pos + 1..].join("\n").trim().to_string();
        if text.is_empty() {
            continue;
        }
        cues.push(Cue { start, end, text });
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    cues
}

pub(crate) fn to_srt(cues: &[Cue]) -> String {
    let mut out = String::new();
    for (i, c) in cues.iter().enumerate() {
        out.push_str(&(i + 1).to_string());
        out.push('\n');
        out.push_str(&format!(
            "{} --> {}\n",
            fmt_time(c.start),
            fmt_time(c.end.max(c.start))
        ));
        out.push_str(c.text.trim());
        out.push_str("\n\n");
    }
    out
}

/// 秒 → 00:00:01,250
pub(crate) fn fmt_time(t: f64) -> String {
    let t = t.max(0.0);
    let h = (t / 3600.0) as u32;
    let m = (t % 3600.0 / 60.0) as u32;
    let s = (t % 60.0) as u32;
    let ms = ((t - t.floor()) * 1000.0).round() as u32;
    let (s, ms) = if ms >= 1000 {
        (s + 1, ms - 1000)
    } else {
        (s, ms)
    };
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

/// 01:02:03,400 / 02:03.4 / 3.5 都认
pub(crate) fn parse_time(s: &str) -> Option<f64> {
    let s = s.trim();
    let (hms, ms) = match s.split_once(',') {
        Some((a, b)) => (a, b),
        None => match s.split_once('.') {
            Some((a, b)) => (a, b),
            None => (s, "0"),
        },
    };
    let parts: Vec<&str> = hms.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut secs = 0.0;
    for p in &parts {
        secs = secs * 60.0 + p.trim().parse::<f64>().ok()?;
    }
    let frac = if ms.is_empty() {
        0.0
    } else {
        let digits = ms.trim();
        let v = digits.parse::<f64>().ok()?;
        v / 10f64.powi(digits.len() as i32)
    };
    Some(secs + frac)
}

/// 波形数据：peaks 已归一到 0–1。
#[derive(Clone, Default)]
pub(crate) struct Wave {
    pub path: Option<PathBuf>,
    pub peaks: Vec<f32>,
    pub dur: f64,
    pub sample_rate: u32,
    pub channels: u16,
}

const BUCKET: usize = 512;
const TARGET: usize = 1600;

pub(crate) fn load_wave(path: &Path) -> Result<Wave, String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let (peaks, sr, ch, total) = match ext.as_str() {
        "wav" => read_wav(path)?,
        "mp3" => read_mp3(path)?,
        _ => return Err("只支持 wav / mp3".into()),
    };
    if peaks.is_empty() || sr == 0 {
        return Err("音频是空的".into());
    }
    let dur = total as f64 / sr as f64;
    let peaks = fit(peaks, TARGET);
    Ok(Wave {
        path: Some(path.to_path_buf()),
        peaks,
        dur,
        sample_rate: sr,
        channels: ch,
    })
}

struct Accum {
    bucket: usize,
    cur: f32,
    n: usize,
    peaks: Vec<f32>,
    total: usize,
}

impl Accum {
    fn new() -> Self {
        Accum {
            bucket: BUCKET,
            cur: 0.0,
            n: 0,
            peaks: Vec::new(),
            total: 0,
        }
    }

    fn push(&mut self, v: f32) {
        self.total += 1;
        let a = v.abs();
        if a > self.cur {
            self.cur = a;
        }
        self.n += 1;
        if self.n >= self.bucket {
            self.peaks.push(self.cur);
            self.cur = 0.0;
            self.n = 0;
        }
    }

    fn finish(mut self) -> (Vec<f32>, usize) {
        if self.n > 0 {
            self.peaks.push(self.cur);
        }
        (self.peaks, self.total)
    }
}

fn read_wav(path: &Path) -> Result<(Vec<f32>, u32, u16, usize), String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("WAV 打不开：{e}"))?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let mut acc = Accum::new();
    match spec.sample_format {
        hound::SampleFormat::Int => {
            let max = (1i64 << (spec.bits_per_sample.min(32) - 1)) as f32;
            for (i, s) in r.samples::<i32>().enumerate() {
                let v = s.map_err(|e| e.to_string())? as f32 / max;
                if i % ch == 0 {
                    acc.push(v);
                }
            }
        }
        hound::SampleFormat::Float => {
            for (i, s) in r.samples::<f32>().enumerate() {
                let v = s.map_err(|e| e.to_string())?;
                if i % ch == 0 {
                    acc.push(v);
                }
            }
        }
    }
    let (peaks, total) = acc.finish();
    Ok((peaks, spec.sample_rate, spec.channels, total * ch))
}

fn read_mp3(path: &Path) -> Result<(Vec<f32>, u32, u16, usize), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("MP3 打不开：{e}"))?;
    let mut dec = minimp3::Decoder::new(BufReader::new(file));
    let mut acc = Accum::new();
    let mut sr = 0u32;
    let mut ch = 0u16;
    loop {
        match dec.next_frame() {
            Ok(frame) => {
                sr = frame.sample_rate as u32;
                ch = frame.channels as u16;
                let step = frame.channels.max(1);
                for s in frame.data.iter().step_by(step) {
                    acc.push(*s as f32 / 32768.0);
                }
            }
            Err(minimp3::Error::Eof) => break,
            Err(minimp3::Error::Io(e)) => return Err(format!("MP3 读失败：{e}")),
            Err(_) => break,
        }
    }
    let (peaks, total) = acc.finish();
    Ok((peaks, sr, ch, total * ch.max(1) as usize))
}

/// 把任意长度的峰值重采样到 n 个桶（取区间最大值，保留瞬态）。
fn fit(src: Vec<f32>, n: usize) -> Vec<f32> {
    if src.len() <= n {
        let max = src.iter().fold(0.0f32, |m, v| m.max(*v)).max(1e-6);
        return src.into_iter().map(|v| v / max).collect();
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let a = i * src.len() / n;
        let b = ((i + 1) * src.len() / n).max(a + 1).min(src.len());
        out.push(src[a..b].iter().fold(0.0f32, |m, v| m.max(*v)));
    }
    let max = out.iter().fold(0.0f32, |m, v| m.max(*v)).max(1e-6);
    out.into_iter().map(|v| v / max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_往返不丢条目() {
        let s =
            "1\n00:00:01,000 --> 00:00:02,500\n你好\n\n2\n00:00:03,000 --> 00:00:04,000\n第二句\n";
        let cues = parse_srt(s);
        assert_eq!(cues.len(), 2);
        assert!((cues[0].start - 1.0).abs() < 1e-6);
        assert!((cues[0].end - 2.5).abs() < 1e-6);
        let out = to_srt(&cues);
        assert!(out.contains("00:00:02,500"));
        assert!(out.contains("第二句"));
    }

    #[test]
    fn 时间解析容错() {
        assert!((parse_time("00:01:02,500").unwrap() - 62.5).abs() < 1e-6);
        assert!((parse_time("02:03.4").unwrap() - 123.4).abs() < 1e-6);
        assert!((parse_time("3.5").unwrap() - 3.5).abs() < 1e-6);
        assert_eq!(fmt_time(62.5), "00:01:02,500");
    }
}
