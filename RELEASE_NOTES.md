# GPU Selector v2.2.0 · Windows x64 正式版

## 2.2.0 — 2026-12-31

- 在「应用设置」中选择程序的 EXE，再按型号指定显卡。可预览、备份和恢复设置，保留 HDR 等其他图形参数。
- 配置方案支持保存和恢复指定显卡。目标设备缺失或硬件标识重复时，停止应用该方案。
- 检查 WorkBuddy 时，如果检测到近期 GPU 崩溃记录，会提示可能的硬件加速保护期。选择器只读检查，不会清除记录。
- 修复清除备份全部失败时缺少错误弹窗的问题。

## 安装与验证

已有用户可在「外观与说明」中检查更新。首次使用可下载 GPUSelector-v2.2.0-windows-x64.exe，便携 ZIP 另附说明和许可证。

选择显卡后请完全退出并重新打开目标应用。检查偏好会核对 Windows 配置，实际渲染设备仍取决于应用和驱动。257 项自动化测试通过。Windows 10 实机兼容性尚未验证。

## English

Select a specific GPU per desktop EXE, save the selection in profiles, and check for recent WorkBuddy GPU crashes. Backup cleanup now reports complete failures. Restart the target app after applying a preference.

Adapted from [nethe-GitHub/select_default_GPU](https://github.com/nethe-GitHub/select_default_GPU) under AGPL-3.0. Third-party notices and corresponding Qt and PySide sources are included in the release.
