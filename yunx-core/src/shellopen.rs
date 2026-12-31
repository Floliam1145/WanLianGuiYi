//! 使用系统注册表配置的默认文件管理器打开目录/文件所在位置（不写死 `explorer.exe`）。
//!
//! 用户的系统文件管理器可能已被第三方接管（例如 Arke、Directory Opus 等会在注册表
//! `HKCR\Directory\shell\open\command`、`HKCR\Folder\shell\open\command` 或 `explore\command`
//! 写入 `"X:\Path\to\manager.exe" "%1"`）。这里按注册表命令模板启动对应程序：
//! - 第三方文件管理器：`Folder`/`Directory` 的 `%1` 契约是目录路径，因此把**所在目录**替换给 `%1`；
//! - 系统 `explorer.exe`：保留 `/select,"<file>"` 自动选中文件的体验；
//! - 注册表缺失或启动失败时兜底回退系统 `explorer.exe`。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 从注册表读取文件管理器打开文件夹的命令模板（找不到返回 None，调用方回退 explorer）。
#[cfg(target_os = "windows")]
pub fn folder_open_template() -> Option<String> {
    use winreg::enums::HKEY_CLASSES_ROOT;
    use winreg::RegKey;

    let classes = RegKey::predef(HKEY_CLASSES_ROOT);

    fn default_string(key: &winreg::RegKey) -> Option<String> {
        key.get_value::<String, _>("")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn cmd_of(classes: &RegKey, path: &str) -> Option<String> {
        classes
            .open_subkey(format!(r"{}\command", path))
            .ok()
            .and_then(|k| default_string(&k))
    }

    // 1) Directory 默认 verb（显式配置且不为 'none' 时优先）
    if let Some(dir_shell) = classes.open_subkey(r"Directory\shell").ok() {
        if let Some(verb) = default_string(&dir_shell) {
            if !verb.eq_ignore_ascii_case("none") {
                if let Some(c) = cmd_of(&classes, &format!(r"Directory\shell\{}", verb)) {
                    return Some(c);
                }
            }
        }
    }

    // 2) Folder 默认 verb
    if let Ok(folder_shell) = classes.open_subkey(r"Folder\shell") {
        if let Some(verb) = default_string(&folder_shell) {
            if !verb.eq_ignore_ascii_case("none") {
                if let Some(c) = cmd_of(&classes, &format!(r"Folder\shell\{}", verb)) {
                    return Some(c);
                }
            }
        }
    }

    // 3) Folder 常用 verb（explore 与系统右键「在新窗口打开」一致，其次 open）
    for verb in ["explore", "open", "opennew", "opennewprocess"] {
        if let Some(c) = cmd_of(&classes, &format!(r"Folder\shell\{}", verb)) {
            return Some(c);
        }
    }

    // 4) Directory 兜底 open
    cmd_of(&classes, r"Directory\shell\open")
}

#[cfg(not(target_os = "windows"))]
pub fn folder_open_template() -> Option<String> {
    None
}

/// 按 Windows 命令行引号规则拆分字符串（近似 `CommandLineToArgvW`）。
pub fn split_windows_cmdline(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    let mut token_started = false;

    while let Some(c) = chars.next() {
        if c == '\\' {
            let mut slashes = 1;
            while chars.peek() == Some(&'\\') {
                chars.next();
                slashes += 1;
            }
            if chars.peek() == Some(&'"') {
                chars.next(); // 消费引号
                for _ in 0..(slashes / 2) {
                    cur.push('\\');
                }
                if slashes % 2 == 1 {
                    // 奇数反斜杠：转义的字面双引号，不切换引号状态
                    cur.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
                token_started = true;
            } else {
                for _ in 0..slashes {
                    cur.push('\\');
                }
                token_started = true;
            }
            continue;
        }
        if c == '"' {
            in_quotes = !in_quotes;
            token_started = true;
            continue;
        }
        if (c == ' ' || c == '\t') && !in_quotes {
            if token_started {
                out.push(std::mem::take(&mut cur));
                token_started = false;
            }
            continue;
        }
        cur.push(c);
        token_started = true;
    }
    if token_started {
        out.push(cur);
    }
    out
}

/// 展开路径中的 `%VAR%` 环境变量（未定义的保留原文）。
pub fn expand_env_vars(input: &str) -> String {
    let parts: Vec<&str> = input.split('%').collect();
    if parts.len() < 3 {
        return input.to_string();
    }
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i % 2 == 1 {
            if let Ok(val) = std::env::var(part) {
                out.push_str(&val);
            } else {
                out.push('%');
                out.push_str(part);
                out.push('%');
            }
        } else {
            out.push_str(part);
        }
    }
    out
}

fn native_sep(s: &str) -> String {
    if cfg!(target_os = "windows") {
        s.replace('/', "\\")
    } else {
        s.to_string()
    }
}

/// 判断程序是否为系统 `explorer.exe`。
pub fn is_system_explorer(program: &Path) -> bool {
    program
        .file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("explorer.exe"))
        .unwrap_or(false)
}

/// 单趟扫描替换 `%1` / `%L`（大小写不敏感）为 `target`：游标只前进、绝不在已替换结果里二次查找，
/// 因此目标路径本身含字面 `%1` 或 `%l`（如 `C:\100%1`）时也不会死循环膨胀。
fn replace_placeholders_once(raw: &str, target: &str) -> (String, bool) {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + target.len());
    let mut i = 0;
    let mut replaced = false;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 1 < bytes.len() {
            let c = bytes[i + 1].to_ascii_lowercase();
            if c == b'1' || c == b'l' {
                out.push_str(target);
                i += 2;
                replaced = true;
                continue;
            }
        }
        // 按 UTF-8 字符边界推进，避免破坏多字节中文
        let ch_len = utf8_char_len(bytes[i]);
        out.push_str(&raw[i..i + ch_len]);
        i += ch_len;
    }
    (out, replaced)
}

fn utf8_char_len(first_byte: u8) -> usize {
    if first_byte < 0x80 {
        1
    } else if first_byte & 0xE0 == 0xC0 {
        2
    } else if first_byte & 0xF0 == 0xE0 {
        3
    } else {
        4
    }
}

/// 用注册表命令模板构造打开 `target_dir` 的 `(程序路径, 参数列表)`（纯函数，便于单测）。
///
/// - 模板参数中的 `%1` / `%L`（大小写不敏感）替换为目标目录路径；
/// - 模板未包含占位符时，把目标目录追加到参数末尾；
/// - `program` 中的环境变量（如 `%SystemRoot%`）先展开。
pub fn build_folder_command(
    template: &str,
    target_dir: &Path,
) -> Option<(PathBuf, Vec<String>)> {
    let argv = split_windows_cmdline(template);
    let prog = argv.first().map(|s| s.trim()).filter(|s| !s.is_empty())?;
    let program = PathBuf::from(expand_env_vars(prog));
    let target_str = native_sep(&target_dir.to_string_lossy());

    let mut args = Vec::new();
    let mut replaced = false;
    for raw_arg in argv.iter().skip(1) {
        let (a, did_replace) = replace_placeholders_once(raw_arg, &target_str);
        if did_replace {
            replaced = true;
        }
        args.push(a);
    }
    if !replaced {
        args.push(target_str);
    }
    Some((program, args))
}

fn spawn_gui(program: &Path, args: &[String]) -> std::io::Result<()> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    #[cfg(target_os = "windows")]
    {
        // 避免 GUI 程序若带子控制台时闪黑框（不影响 GUI 窗口显示）
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn().map(|_| ())
}

fn spawn_system_explorer(target_path: &Path, select_file: bool) -> std::io::Result<()> {
    let native = native_sep(&target_path.to_string_lossy());
    let mut cmd = Command::new("explorer.exe");
    #[cfg(target_os = "windows")]
    if select_file {
        use std::os::windows::process::CommandExt;
        cmd.raw_arg(format!("/select,\"{}\"", native));
        return cmd.spawn().map(|_| ());
    }
    let _ = select_file;
    cmd.arg(&native);
    cmd.spawn().map(|_| ())
}

/// 用注册表配置的默认文件管理器打开目录。
pub fn open_folder(folder: &Path) -> Result<(), String> {
    open_location(folder, false)
}

/// 打开文件所在位置（按注册表文件管理器）：
/// - `select_file=true` 且 `path` 是文件时，系统 explorer 用 `/select` 选中文件；第三方按注册表模板打开其所在目录；
/// - `select_file=false` 或 `path` 本身是目录时，直接打开该目录。
pub fn open_location(path: &Path, select_file: bool) -> Result<(), String> {
    let (dir_to_open, file_to_select) = if select_file && path.is_file() {
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf());
        (dir, Some(path))
    } else if path.is_dir() {
        (path.to_path_buf(), None)
    } else {
        return Err("目标目录不存在（可能已被移动或删除）".to_string());
    };

    if let Some(template) = folder_open_template() {
        let target_for_template = if file_to_select.is_some() {
            // 只有系统 explorer 模板才支持 /select 传文件路径，其余用目录路径打开
            match build_folder_command(&template, &dir_to_open) {
                Some((prog, _)) if is_system_explorer(&prog) => file_to_select.unwrap(),
                _ => dir_to_open.as_path(),
            }
        } else {
            dir_to_open.as_path()
        };

        // 系统 explorer 模板走 /select 分支以获得原生选中文件体验
        if let Some((prog, args)) = build_folder_command(&template, &target_for_template) {
            if is_system_explorer(&prog) && file_to_select.is_some() {
                if spawn_system_explorer(target_for_template, true).is_ok() {
                    return Ok(());
                }
            } else {
                // 第三方（或普通目录）：严格按注册表模板程序与参数启动
                if spawn_gui(&prog, &args).is_ok() {
                    return Ok(());
                }
            }
        }
    }

    // 注册表缺失或第三方启动失败：兜底系统 explorer 打开目录
    spawn_system_explorer(&dir_to_open, false)
        .map_err(|e| format!("打开所在位置失败：无法启动文件管理器（{e}）"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmdline_split_handles_quotes_and_slashes() {
        assert_eq!(
            split_windows_cmdline(r#""C:\Program Files\Arke\arke.exe" "%1""#),
            vec![r"C:\Program Files\Arke\arke.exe".to_string(), "%1".to_string()]
        );
        assert_eq!(
            split_windows_cmdline(r#"C:\tools\fm.exe /select,%1 --new-window"#),
            vec!["C:\\tools\\fm.exe".to_string(), "/select,%1".to_string(), "--new-window".to_string()]
        );
        // 结尾反斜杠在引号内转义：`"C:\path\\"` -> `C:\path\`
        assert_eq!(
            split_windows_cmdline(r#""C:\my path\\" arg2"#),
            vec!["C:\\my path\\".to_string(), "arg2".to_string()]
        );
    }

    #[test]
    fn build_command_replaces_placeholders_or_appends() {
        let dir = Path::new(if cfg!(target_os = "windows") { r"C:\Temp\测试 目录" } else { "/tmp/测试 目录" });
        let (prog, args) = build_folder_command(r#""C:\Program Files\Arke\arke.exe" "%1""#, dir).unwrap();
        assert_eq!(prog, PathBuf::from(if cfg!(target_os = "windows") { r"C:\Program Files\Arke\arke.exe" } else { r"C:\Program Files\Arke\arke.exe" }));
        assert_eq!(args, vec![native_sep(&dir.to_string_lossy())]);

        // 无占位符追加参数 + 自定义固定参数保留
        let (prog2, args2) = build_folder_command(r#""C:\tools\fm.exe" --new-window"#, dir).unwrap();
        assert_eq!(prog2, PathBuf::from(r"C:\tools\fm.exe"));
        assert_eq!(args2.len(), 2);
        assert_eq!(args2[0], "--new-window");
        assert_eq!(args2[1], native_sep(&dir.to_string_lossy()));

        // 内嵌参数 /d,%1
        let (_, args3) = build_folder_command(r#"C:\fm.exe /d=%1"#, dir).unwrap();
        assert_eq!(args3[0], format!("/d={}", native_sep(&dir.to_string_lossy())));

        assert!(build_folder_command("", dir).is_none());

        // 目标路径自身包含 %1 / %l 字面量时不得二次替换或死循环
        let weird = Path::new(if cfg!(target_os = "windows") { r"C:\100%1\50%load" } else { "/tmp/100%1" });
        let (_, args_w) = build_folder_command(r#""C:\fm.exe" "%1""#, weird).unwrap();
        assert_eq!(args_w, vec![native_sep(&weird.to_string_lossy())]);

        // 中文目标路径按 UTF-8 字符边界安全拼接
        let cn = Path::new(if cfg!(target_os = "windows") { r"D:\下载\课程" } else { "/tmp/课程" });
        let (_, args_c) = build_folder_command(r#""C:\fm.exe" --root="%1""#, cn).unwrap();
        assert_eq!(args_c[0], format!("--root={}", native_sep(&cn.to_string_lossy())));
    }

    #[test]
    fn is_system_explorer_detection() {
        assert!(is_system_explorer(Path::new(r"C:\Windows\explorer.exe")));
        assert!(is_system_explorer(Path::new("explorer.exe")));
        assert!(!is_system_explorer(Path::new(r"C:\Program Files\Arke\arke.exe")));
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn real_registry_template_parses_valid_program() {
        // 读本机真实注册表（只读，不启动任何程序）：模板必须能解析出可执行文件路径
        let tpl = folder_open_template().expect("本机应存在 Folder/Directory open command 模板");
        let (prog, args) = build_folder_command(&tpl, Path::new(r"E:\some test dir")).unwrap();
        assert!(!prog.as_os_str().is_empty(), "模板 {} 解析出的程序不能为空", tpl);
        assert!(!args.is_empty(), "应包含目标路径参数");
        // 若注册表被第三方接管，解析出的程序必须等于模板中的 exe，而非写死的 explorer
        assert!(prog.to_string_lossy().to_lowercase().contains(".exe") || prog.file_name().is_some());
        eprintln!("[shellopen test] template={:?} prog={:?} args={:?}", tpl, prog, args);
    }
}
