# LitPrism 1.1.0 升级与回退（Windows x64）

**先确认旧版类型，再备份。** 两个旧版都显示 1.0.0。打开「设置 → 关于」查看数据库版本，也可以从快捷方式的目标程序辨认。

| 旧版 | 主程序 | 升级前备份 | 升级方式 |
|---|---|---|---|
| Tauri 1.0.0 | `litprism-desktop.exe` | schema v18 | 退出旧版，在原安装位置覆盖安装 |
| Electron 1.0.0 | `LitPrism.exe` | schema v17 | 退出旧版，安装 Tauri，首次打开时升级数据库到 v18 |

本次 Tauri 候选包为 `LitPrism_1.1.0_x64-setup.exe`。保留原安装包和升级前的 ZIP，直到确认新版本与备份都可用。**Electron 1.0.0 无法恢复 v18 备份。**

请使用通过[安装、迁移和覆盖回退验收](https://github.com/kingjone0/litprism/actions/runs/51908701940)的 `74b2317` 候选包，共 34,211,119 字节。早期同名包 `099529b` 存在核验审计记录未落盘的问题，已在新版修复。新版不会补写旧包遗漏的记录。在安装包所在目录运行 `Get-FileHash -Algorithm SHA256 .\LitPrism_1.1.0_x64-setup.exe`，本次校验值为 `878928267df6196ceea554e5c8c7c8716fbffc030e215615aa579f9f58e505c0`。

## 升级前

1. 等待导入、解读、对比和审核保存完成。在「设置 → 备份与恢复」记下当前数据目录。如果已经安排切换，先完成重启或取消切换，确认看到的是要升级的研究库。
2. 勾选「包含托管目录中的原文文件」，点「下载备份」。把 ZIP 放在安装目录和研究库之外，文件名注明日期、Electron 或 Tauri 以及 v17 或 v18。另行保存托管目录外的原件。备份不包含密钥，请确认自己能重新配置模型。
3. 在「恢复或迁移到新目录」选择刚下载的 ZIP，核对预检显示的论文、审核记录和原文信息。预检通过后即可退出，无需恢复。若预检失败，先解决备份问题。
4. 完全退出两个版本及访问同库的 CLI、MCP 和数据库工具。不要直接复制使用中的数据库或 WAL 文件。

## 安装与核对

1. 用原来的 Windows 用户运行候选包。已有 Tauri 时选择原安装目录，无需先卸载。只有 Electron 时保留旧程序，使用 Tauri 默认安装目录。不要把 Tauri 指向 Electron 的程序目录。
2. 通过「LitPrism」快捷方式启动，在侧栏及「设置 → 关于」确认 **v1.1.0** 和 **schema v18**。确认「备份与恢复」里的当前数据目录与记录一致。若看到空库，先退出并核对 Windows 用户、快捷方式和数据目录，避免重复导入。
3. 打开一份旧 PDF，抽查标注、已审核的知识、历史问答和对比报告。新建一条测试会话，退出再打开确认它仍存在。检查模型配置，新目录恢复后需要重新填写密钥并选模。
4. 确认无误后再考虑卸载旧 Electron。默认情况下 Electron 安装在 `%LOCALAPPDATA%\Programs\LitPrism`，Tauri 安装在 `%LOCALAPPDATA%\LitPrism`，后者也可能包含配置和数据。**不要删除整个 LitPrism 目录。**

正常主窗口有一层自绘标题栏。若出现「论文库正在使用中」，请关闭提示窗口和占用该库的程序，再启动。提示窗口保留 Windows 标题栏，便于后台未启动时关闭。不要删锁文件、数据库或日志来解锁。

## 需要回退时

**恢复升级前的备份会回到备份时刻。** 新版能打开时，先另存一份含原文的新版备份，保留升级后的目录。升级后新增的记录不会自动合并回旧库。若没有升级前备份，请先保留现状，避免尝试改写 schema 版本。

### 回到 Tauri 1.0.0

1. 退出新版，在 Windows「设置 → 应用」卸载 Tauri 1.1.0，保留用户数据。重新安装原 Tauri 1.0.0。本次验证使用的是 `5f79928` 候选包。
2. 启动旧版，在「设置 → 备份与恢复」选择升级前的 v18 ZIP。按下面的「恢复到新目录」操作。若当前库无法启动，用下方隔离启动方法，将程序路径换为旧 Tauri 的 `litprism-desktop.exe` 并使用独立的空白根目录。

### 回到 Electron 1.0.0

使用升级前的 **v17 ZIP**。不要让旧版继续写入升级后的 v18 库。关闭所有 LitPrism 窗口，若已卸载 Electron，先重装并取消自动启动。打开一个新的 PowerShell 窗口，按下面的方式启动旧版。命令只改变本次 PowerShell 及其子进程的环境，不更改系统设置。

```powershell
$env:LITPRISM_HOME = Join-Path $env:LOCALAPPDATA 'LitPrism-Electron-v17-Recovery'
Remove-Item Env:LITPRISM_CONFIG, Env:LITPRISM_DATA_DIR -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $env:LITPRISM_HOME -Force | Out-Null
Start-Process -FilePath "$env:LOCALAPPDATA\Programs\LitPrism\LitPrism.exe"
```

第一次请选未使用的根目录名。自定义安装路径时替换最后一行的路径。每次启动这个恢复环境都要用相同的根目录和启动命令，普通快捷方式仍指向默认环境。先核对当前目录确实在隔离根目录下，再选择 v17 ZIP。

### 恢复到新目录

1. 在「设置 → 备份与恢复」中选好备份，等待预检通过。填写一个**尚不存在**的绝对路径，例如 `D:\Research\LitPrism-Recovered`。父目录必须存在，目标不能放在当前库里，也不能覆盖其上级目录。
2. 点击「恢复备份到新目录」。校验成功后点击「重启后使用恢复目录」，退出并用同一方式重新启动。在切换前可以取消，安排切换后写入会暂停。
3. 核对数据目录、原件、标注、会话、审核和导出，再重新配置模型。保留原目录及两份备份。使用 `LITPRISM_DATA_DIR` 固定数据路径时，先核对并解除该进程的覆盖设置，才能使用界面切换。
