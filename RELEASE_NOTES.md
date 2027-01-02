# GPU Selector v2.3.0 · 正式版

Windows x64 用户可直接下载 GPUSelector-v2.3.0-windows-x64.exe，或从 2.2.0 的“外观与说明 → 检查更新”升级。

## 2.3.0 — Rust 后端

- 保留原有面板布局。Rust 负责注册表读写与回滚、显卡枚举、图形探针、应用偏好、方案校验和计划生成、存储、更新下载、安装与回滚。
- Python/PySide6 保留界面、事件调度、数据转换和 Qt 回收站调用。源码未构建原生模块时保留 Python 回退。
- 完成 257 项 Python 测试和 5 项 Rust 测试。打包 EXE 的 32/64 位 OpenGL、Direct3D 11、离线许可检查通过。隔离副本从 2.2.0 更新、文件占用重试及启动失败回滚通过。
- 尚未在 Windows 10 实机测试，也未对真实 GPU 配置执行写入、UAC 提升或重启后切换验证。

基于 [nethe-GitHub/select_default_GPU](https://github.com/nethe-GitHub/select_default_GPU) 改编，作者 Freeze7y，按 AGPL-3.0 发布。
