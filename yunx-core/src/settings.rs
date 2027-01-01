//! 应用设置：主题、引擎、线程数、保存目录等，持久化到 %LOCALAPPDATA%/yunx-rs/settings.json。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 主题色（Material 3 primary）
    pub theme_color: String,
    /// 自定义界面背景色（空 = 跟随深浅模式的默认背景）
    pub bg_color: String,
    /// dark / light
    pub theme: String,
    /// builtin / aria2 / gopeed
    pub engine: String,
    pub threads: u32,
    pub save_dir: String,
    /// GitHub 镜像前缀（空 = 内置默认）
    pub mirror_prefix: String,
    /// GitHub Token（更新检查/限流用）
    pub github_token: String,
    /// 主窗口尺寸（启动时恢复）
    pub window_width: f64,
    pub window_height: f64,
    /// 夸克取链方式：true=免转存（直接换直链不写入网盘）；默认关闭（走转存）
    pub quark_no_save_download: bool,
    /// 引擎独立线程数：内置分片
    pub threads_builtin: u32,
    /// 引擎独立线程数：aria2（上限 16）
    pub threads_aria2: u32,
    /// 引擎独立线程数：gopeed
    pub threads_gopeed: u32,
    /// 界面语言：auto（跟随系统）/ zh / en
    pub language: String,
    /// 下载失败后在同一引擎内自动重试的最大次数（0~10，0 = 不自动重试；内置按断点续传续下）
    pub retry_count: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme_color: "#6750A4".into(),
            bg_color: String::new(),
            theme: "dark".into(),
            engine: "builtin".into(),
            threads: 8,
            save_dir: String::new(),
            mirror_prefix: String::new(),
            github_token: String::new(),
            window_width: 480.0,
            window_height: 900.0,
            quark_no_save_download: false,
            threads_builtin: 8,
            threads_aria2: 16,
            threads_gopeed: 16,
            language: "auto".to_string(),
            retry_count: 3,
        }
    }
}

/// 主窗口允许的逻辑尺寸范围（与 tauri.conf.json 的 minWidth/minHeight 对齐）。
///
/// 注意：Tauri 的 `set_size` 在 Windows 上会绕过窗口 min 约束，所以保存/恢复尺寸时
/// 必须自己再 clamp 一次；否则 settings.json 里一个极小值会让窗口永久变成一条细缝。
pub const WINDOW_MIN_WIDTH: f64 = 400.0;
pub const WINDOW_MIN_HEIGHT: f64 = 300.0;
pub const WINDOW_MAX_SIDE: f64 = 10000.0;

/// 清洗窗口尺寸：任何来源（用户拖动、最小化几何、被改坏的 settings.json）
/// 都只能落在合理范围；NaN/∞ 回退到默认 480x900。
pub fn sanitize_window_size(width: f64, height: f64) -> (f64, f64) {
    let w = if width.is_finite() {
        width.clamp(WINDOW_MIN_WIDTH, WINDOW_MAX_SIDE)
    } else {
        480.0
    };
    let h = if height.is_finite() {
        height.clamp(WINDOW_MIN_HEIGHT, WINDOW_MAX_SIDE)
    } else {
        900.0
    };
    (w, h)
}

fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("yunx-rs")
}

pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Settings {
        Self::load_from(&settings_path())
    }

    /// 从指定路径读取（含向后兼容）：
    /// - 缺字段：由结构级 `#[serde(default)]` 用默认值补齐（旧版本 settings.json 不丢已有设置）
    /// - 完全无法解析（文件损坏）：先把原文件备份为 `settings.json.bak`，再回退默认值，
    ///   避免下一次保存把用户的原始文件静默覆盖。
    pub fn load_from(path: &std::path::Path) -> Settings {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Settings::default();
        };
        match serde_json::from_str::<Settings>(&text) {
            Ok(settings) => settings,
            Err(_) => {
                let backup = path.with_extension("json.bak");
                let _ = std::fs::copy(path, &backup);
                Settings::default()
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = settings_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        // 兜底：无论调用方怎么赋值，落盘的窗口尺寸一定是合法的（不会写出 144.8x19.2 这种值）
        let mut clean = self.clone();
        let (w, h) = sanitize_window_size(self.window_width, self.window_height);
        clean.window_width = w;
        clean.window_height = h;
        let text = serde_json::to_string_pretty(&clean)?;
        std::fs::write(&path, text)?;
        Ok(())
    }

    /// 启动恢复用的窗口尺寸（已 clamp；兼容被旧版本写坏的 settings.json）。
    pub fn window_size(&self) -> (f64, f64) {
        sanitize_window_size(self.window_width, self.window_height)
    }

    /// 按键设置值（字符串），落盘并返回更新后的设置（写盘失败返回 Err，不谎报保存成功）。
    pub fn set_key(&mut self, key: &str, value: &str) -> Result<Settings> {
        self.set_key_value(key, value);
        self.save()?;
        Ok(self.clone())
    }

    /// 仅更新内存字段（不读写磁盘）：保证返回值与 `save()` 落盘的清洗结果一致。
    pub fn set_key_value(&mut self, key: &str, value: &str) {
        match key {
            "theme_color" => self.theme_color = value.to_string(),
            "bg_color" => self.bg_color = value.trim().to_string(),
            "theme" => self.theme = value.to_string(),
            "engine" => self.engine = value.to_string(),
            "threads" => {
                if let Ok(n) = value.parse::<u32>() {
                    self.threads = n.clamp(1, 16384);
                }
            }
            "retry_count" => {
                if let Ok(v) = value.trim().parse::<i64>() {
                    self.retry_count = v.clamp(0, 10) as u32;
                }
            }
            "save_dir" => self.save_dir = value.to_string(),
            "mirror_prefix" => self.mirror_prefix = value.to_string(),
            "github_token" => self.github_token = value.to_string(),
            "window_width" => {
                if let Ok(v) = value.parse::<f64>() {
                    self.window_width = sanitize_window_size(v, self.window_height).0;
                }
            }
            "window_height" => {
                if let Ok(v) = value.parse::<f64>() {
                    self.window_height = sanitize_window_size(self.window_width, v).1;
                }
            }
            "quark_no_save_download" => self.quark_no_save_download = value == "true" || value == "1",
            "threads_builtin" => {
                if let Ok(v) = value.parse::<u32>() {
                    self.threads_builtin = v.clamp(1, 16384);
                }
            }
            "threads_aria2" => {
                if let Ok(v) = value.parse::<u32>() {
                    self.threads_aria2 = v.clamp(1, 16);
                }
            }
            "threads_gopeed" => {
                if let Ok(v) = value.parse::<u32>() {
                    self.threads_gopeed = v.clamp(1, 256);
                }
            }
            "language" => {
                self.language = match value.trim().to_lowercase().as_str() {
                    "zh" => "zh".to_string(),
                    "en" => "en".to_string(),
                    _ => "auto".to_string(),
                };
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod compat_tests {
    use super::*;

    /// 旧版 settings.json（本次多语言改造前）缺少 language / threads_builtin / etc. 字段：
    /// 结构级 serde(default) 必须能补齐缺字段并保留原有用户设置，不能被整份重置。
    #[test]
    fn old_settings_without_new_fields_keep_values() {
        let dir = std::env::temp_dir().join("yunx-settings-compat-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r##"{
  "theme_color": "#FF0000",
  "theme": "light",
  "engine": "aria2",
  "threads": 64,
  "save_dir": "D:\\Downloads",
  "mirror_prefix": "https://mirror.example/",
  "github_token": "ghp_secret",
  "window_width": 600.0,
  "window_height": 800.0,
  "quark_no_save_download": true,
  "threads_builtin": 32,
  "threads_aria2": 8,
  "threads_gopeed": 24
}"##,
        )
        .unwrap();
        let s = Settings::load_from(&path);
        assert_eq!(s.theme_color, "#FF0000");
        assert_eq!(s.theme, "light");
        assert_eq!(s.engine, "aria2");
        assert_eq!(s.threads, 64);
        assert_eq!(s.save_dir, "D:\\Downloads");
        assert_eq!(s.mirror_prefix, "https://mirror.example/");
        assert_eq!(s.github_token, "ghp_secret");
        assert_eq!(s.window_width, 600.0);
        assert_eq!(s.quark_no_save_download, true);
        assert_eq!(s.threads_builtin, 32);
        assert_eq!(s.threads_aria2, 8);
        assert_eq!(s.threads_gopeed, 24);
        // 新字段缺省 → 默认值
        assert_eq!(s.language, "auto");
        assert_eq!(s.retry_count, 3);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_count_default_and_set_key_clamped() {
        let mut s = Settings::default();
        assert_eq!(s.retry_count, 3);
        s.set_key_value("retry_count", "5");
        assert_eq!(s.retry_count, 5);
        s.set_key_value("retry_count", "0");
        assert_eq!(s.retry_count, 0);
        s.set_key_value("retry_count", "99");
        assert_eq!(s.retry_count, 10);
        s.set_key_value("retry_count", "-4");
        assert_eq!(s.retry_count, 0);
        s.set_key_value("retry_count", "abc");
        assert_eq!(s.retry_count, 0, "非法字符串不应改动原值");
        let loaded: Settings = serde_json::from_str(r#"{"retry_count": 7}"#).unwrap();
        assert_eq!(loaded.retry_count, 7);
    }

    /// 窗口尺寸记忆：极小值（最小化时 Windows 报的 ~160x21）/ 负数 / NaN / 超大值
    /// 都不能原样落盘或恢复 —— 否则窗口会变成一条细缝。
    #[test]
    fn window_size_is_sanitized() {
        assert_eq!(sanitize_window_size(144.8, 19.2), (400.0, 300.0));
        assert_eq!(sanitize_window_size(-10.0, 0.0), (400.0, 300.0));
        assert_eq!(sanitize_window_size(f64::NAN, f64::INFINITY), (480.0, 900.0));
        assert_eq!(sanitize_window_size(480.0, 748.0), (480.0, 748.0));
        assert_eq!(sanitize_window_size(99999.0, 99999.0), (10000.0, 10000.0));
        let mut s = Settings::default();
        s.window_width = 144.8;
        s.window_height = 19.2;
        assert_eq!(s.window_size(), (400.0, 300.0));
    }

    /// set_key 对 NaN / inf 也必须清洗后写回 self，保证返回值（序列化给前端）与落盘一致，
    /// 不会出现内存 NaN 被 serde_json 序列化成 null、磁盘却是默认值的分裂。
    #[test]
    fn bg_color_defaults_empty_and_settable_without_touching_disk() {
        // 旧 settings.json 无 bg_color 字段 → serde default 补空串（默认背景）
        let s: Settings = serde_json::from_str(r##"{"theme_color":"#6750A4","theme":"dark"}"##).unwrap();
        assert_eq!(s.bg_color, "");
        let mut s = Settings::default();
        s.set_key_value("bg_color", "  #000000  ");
        assert_eq!(s.bg_color, "#000000");
        s.set_key_value("bg_color", "");
        assert_eq!(s.bg_color, "", "空串用于恢复默认背景");
    }

    #[test]
    fn set_key_non_finite_window_size_is_sanitized_in_return_value() {
        let mut s = Settings::default();
        for raw in ["NaN", "nan", "inf", "-inf", "-Infinity"] {
            s.set_key_value("window_width", raw);
            s.set_key_value("window_height", raw);
            let (w, h) = (s.window_width, s.window_height);
            assert!(w.is_finite() && h.is_finite(), "{raw} 不应产生非有限尺寸");
            assert!((w - 480.0).abs() < f64::EPSILON && (h - 900.0).abs() < f64::EPSILON);
            let v = serde_json::to_value(&s).unwrap();
            assert!(v["window_width"].is_f64() && v["window_height"].is_f64());
        }
        s.set_key_value("window_width", "0");
        s.set_key_value("window_height", "99999");
        assert_eq!(s.window_width, WINDOW_MIN_WIDTH);
        assert_eq!(s.window_height, WINDOW_MAX_SIDE);
    }

    /// 完全损坏的 settings.json：先备份 .bak（不静默丢原文件），再回退默认。
    #[test]
    fn corrupt_settings_backed_up_and_defaulted() {
        let dir = std::env::temp_dir().join("yunx-settings-corrupt-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        std::fs::write(&path, "{ not valid json !!!").unwrap();
        let s = Settings::load_from(&path);
        assert_eq!(s.engine, "builtin");
        assert!(path.with_extension("json.bak").is_file(), "原始损坏文件应备份为 .bak");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("json.bak"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
