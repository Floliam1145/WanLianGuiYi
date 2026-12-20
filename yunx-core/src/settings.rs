//! 应用设置：主题、引擎、线程数、保存目录等，持久化到 %LOCALAPPDATA%/yunx-rs/settings.json。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 主题色（Material 3 primary）
    pub theme_color: String,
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
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme_color: "#6750A4".into(),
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
        }
    }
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
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, text)?;
        Ok(())
    }

    /// 按键设置值（字符串），返回更新后的设置。
    pub fn set_key(&mut self, key: &str, value: &str) -> Settings {
        match key {
            "theme_color" => self.theme_color = value.to_string(),
            "theme" => self.theme = value.to_string(),
            "engine" => self.engine = value.to_string(),
            "threads" => {
                if let Ok(n) = value.parse::<u32>() {
                    self.threads = n.clamp(1, 16384);
                }
            }
            "save_dir" => self.save_dir = value.to_string(),
            "mirror_prefix" => self.mirror_prefix = value.to_string(),
            "github_token" => self.github_token = value.to_string(),
            "window_width" => {
                if let Ok(v) = value.parse::<f64>() {
                    self.window_width = v.clamp(400.0, 10000.0);
                }
            }
            "window_height" => {
                if let Ok(v) = value.parse::<f64>() {
                    self.window_height = v.clamp(300.0, 10000.0);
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
                    self.threads_gopeed = v.clamp(1, 16384);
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
        let _ = self.save();
        self.clone()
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
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&dir);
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
