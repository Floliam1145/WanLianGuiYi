; 万链归一 NSIS 安装钩子
;
; 旧品牌「YunXi」迁移：新版安装时同步清理旧安装目录、快捷方式与卸载注册表项。
; （程序启动时 migrate_legacy_brand() 也会做同样的事，双保险、幂等）

!macro NSIS_HOOK_PREINSTALL
  DetailPrint "Removing legacy YunXi installation..."
  Delete "$DESKTOP\YunXi.lnk"
  Delete "$SMPROGRAMS\YunXi.lnk"
  ; 旧 1.0.0 的 update_apply 在安装完成后会探测 %LOCALAPPDATA%\YunXi\yunx-desktop.exe 候选并重启它。
  ; 旧 exe 仍在运行（被占用删不掉）时先重命名（同卷 rename 可行），让旧更新器的候选探测失败，
  ; 否则旧更新器会把旧 1.0.0 又启动回来（与 POSTINSTALL 启动的 1.0.2 双开）。
  IfFileExists "$LOCALAPPDATA\YunXi\yunx-desktop.exe" 0 +2
    Rename "$LOCALAPPDATA\YunXi\yunx-desktop.exe" "$LOCALAPPDATA\YunXi\yunx-desktop.exe.old"
  RMDir /r "$LOCALAPPDATA\YunXi"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\YunXi"
  ; 旧版 WebView2 缓存目录（旧 identifier，安全可删）
  RMDir /r "$LOCALAPPDATA\com.yunx.desktop.rs"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; 安装完成（含静默 /S）后启动新版本。
  ; 自动更新依赖它接管：1.0.0 的旧 update_apply 找不到新目录候选会直接退出；
  ; 1.0.1 的 restart.cmd 是 UTF-8 无 BOM 批处理，在 CP936 下中文路径会乱码。
  ; ExecShell 走宽字符 API，不受中文安装目录（%LOCALAPPDATA%\万链归一）影响。
  ExecShell "open" "$INSTDIR\yunx-desktop.exe"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
!macroend
