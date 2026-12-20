; 万链归一 NSIS 安装钩子
;
; 旧品牌「YunXi」迁移：新版安装时同步清理旧安装目录、快捷方式与卸载注册表项。
; （程序启动时 migrate_legacy_brand() 也会做同样的事，双保险、幂等）

!macro NSIS_HOOK_PREINSTALL
  DetailPrint "Removing legacy YunXi installation..."
  Delete "$DESKTOP\YunXi.lnk"
  Delete "$SMPROGRAMS\YunXi.lnk"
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
