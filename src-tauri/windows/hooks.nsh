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
!macroend

!macro NSIS_HOOK_PREUNINSTALL
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
!macroend
