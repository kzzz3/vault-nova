# Vault Nova

本机加密密码库。Tauri 2 + Rust 内核，前端为不依赖框架的原生 HTML / CSS / ES Module。

## 功能

- Argon2id 派生密钥、AES-256-GCM 加密，整库落盘为单个 `vault.json`
- 主密码解锁，会话超时自动锁定；隐藏到托盘后的免登录宽限期可单独设置
- 托盘常驻：左键唤起 / 隐藏，菜单支持锁定与退出
- 条目列表即时搜索（服务名、用户名、备注）、字段级复制、密码强度评估
- 密码生成器：长度与字符集实时预览，确认后写入条目
- 复制密码 20 秒后自动清除剪贴板；锁定时立即清除
- 设置：自动锁定、免登录时长、窗口置顶、开机启动、全局唤起快捷键、明文 JSON 导入 / 导出
- CLI：`init` / `add` / `get` / `list` / `delete` / `generate`

## 快捷键

| 按键 | 作用 |
| --- | --- |
| `Ctrl + K` | 聚焦搜索 |
| `Ctrl + N` | 新建条目 |
| `Ctrl + S` | 保存当前条目 |
| `Ctrl + L` | 锁定保险库 |
| `Ctrl + ,` | 打开设置 |
| `↑` / `↓` | 在条目列表中移动 |
| `Esc` | 清空搜索 / 关闭弹窗 |
| `Ctrl + Shift + Q` | 全局唤起或隐藏窗口（可在设置中重新录制） |

## 开发

```bash
cargo run                 # 桌面端（debug）
cargo build --release     # 产物：target/release/vault-nova.exe、vault-cli.exe
cargo test                # Rust 单元测试（加密、会话、导入导出）
```

界面代码在 `ui/`，无需打包工具：改完直接重新 `cargo build` 即可，前端资源编译期内嵌进二进制。

```
src/
  app_core.rs     会话、条目 CRUD、明文导入导出
  desktop.rs      Tauri 命令、托盘、窗口与全局快捷键
  desktop_prefs.rs 桌面偏好读写
  vault.rs        加密文件格式与 KDF
  password.rs     密码生成
  cli.rs          vault-cli
ui/
  index.html      结构
  css/base.css    设计令牌与基础控件
  css/app.css     布局与各界面
  js/bridge.js    Tauri 命令封装与错误文案
  js/dom.js       图标、提示、确认框、剪贴板、格式化
  js/app.js       状态、渲染、快捷键
```

## 数据位置

`vault.json` 与 `setting.json` 的解析顺序：

1. 当前工作目录
2. 可执行文件所在目录
3. `%APPDATA%\Vault Nova\`

## 安全说明

- 主密码无法找回，丢失后只能删除保险库重建
- 「导出」生成的是未加密 JSON，请只保存到自己信任的位置
- 剪贴板中的密码会在 20 秒后自动清除，锁定保险库时也会立即清除

## 更新记录

### 0.2.0

- 界面与交互整体重做：深色工作台、双栏布局、图标体系、焦点与动效规范
- 新增条目搜索（含高亮与空状态）、键盘导航、全局快捷键、锁定按钮与会话倒计时
- 密码生成器改为面板内预览后确认，新增密码强度评估
- 用应用内确认框替换系统 `confirm`，设置改为分区式对话框并补上数据位置与导入导出入口
- 复制密码后自动清理剪贴板；会话过期 / 锁定会立即清除界面中的明文
- 移除旧版界面样式与脚本，前端拆分为 bridge / dom / app 三个模块

### 0.1.1

- 保留升级安装目录，修复保险库交互与数据保存可靠性
