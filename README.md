# Vault Nova

本机加密密码管理器，基于 Tauri 2 + Rust 内核与原生 HTML / CSS / ES Module。

## 特性

- **加密存储**：Argon2id 派生密钥 + AES-256-GCM 加密，原子写入单个 `vault.json`；会话内缓存派生密钥，锁定后清零敏感内存
- **会话与安全**：超时自动锁定、托盘隐藏宽限、复制密码 20 秒自动清除（锁定时立即清除）、严格 CSP 与最小权限 ACL
- **桌面交互**：托盘左键唤起/隐藏、右键锁定/退出，支持全局快捷键、始终置顶、开机后台自启、多词搜索高亮与密码强度评估
- **备份与 CLI**：支持明文 JSON 导入/导出（原生文件选择器），内置 `vault-cli`（`init` / `add` / `get` / `list` / `delete` / `generate`）

## 快捷键

| 按键 | 作用 |
| --- | --- |
| `Ctrl + K` | 聚焦搜索 |
| `Ctrl + N` | 新建条目 |
| `Ctrl + S` | 保存条目 |
| `Ctrl + L` | 锁定保险库 |
| `Ctrl + ,` | 打开设置 |
| `↑` / `↓` | 切换列表项 |
| `Esc` | 清空搜索 / 关闭面板与弹窗 |
| `Ctrl + Shift + Q` | 全局唤起或隐藏（可在设置中修改） |

## 开发

```bash
cargo run                 # 启动桌面端
cargo build --release     # 生成 target/release/vault-nova.exe 与 vault-cli.exe
cargo test                # 运行单元测试
```

前端位于 `ui/`，无构建步骤，编译时内嵌至可执行文件。

## 数据位置

`vault.json` 与 `setting.json` 按以下顺序解析（桌面端与 CLI 一致）：

1. 当前工作目录
2. 可执行文件所在目录
3. `%APPDATA%\Vault Nova\`

> 主密码无法找回；导出的明文 JSON 不含加密保护，请妥善保管。
