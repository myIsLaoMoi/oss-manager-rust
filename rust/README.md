# OSS Manager · Rust 后端

## 下载与运行

1. 登录 GitHub，打开 [Rust backend 构建记录](https://github.com/myIsLaoMoi/oss-manager-rust/actions/workflows/rust-build.yml)。选择 `dev` 分支最近一次成功的运行，在页面底部的 **Artifacts** 下载 `oss-manager-windows-x64`。
2. 将 ZIP 完整解压到可写目录，保留 `oss-manager.exe`、`start.bat` 和 `static` 的相对位置。包内的 `SHA256SUMS.txt` 记录各文件的校验值。
3. 双击解压目录中的 `start.bat`，看到 HTTP 地址后用浏览器打开。无需安装 Java、Rust、Node.js 或外部数据库。仓库根目录下的同名脚本用于 Java 版。

全新数据库默认监听 [http://localhost:4122](http://localhost:4122)。用浏览器打开首页，创建唯一账号并登录，然后建立 Bucket 和 Project。第一个桶和项目会自动选中。控制台按 Ctrl+C 停止服务。健康检查可访问 [/api/system/ping](http://localhost:4122/api/system/ping)。

项目保持原 Java 源码和前端构建产物不变。打包时从仓库的 `src/main/resources/static` 复制原版网页，运行时优先读取程序旁的 `static`，浏览器与 API 同源。要使用原作者另行提供的前端，把 `OSS_STATIC_DIR` 指向含 `index.html` 的构建目录。独立开发服务器可把 `/api` 代理到 Rust 监听地址，保留 `X-OSS-Token`、`Range` 和 multipart 请求体。

## 独立运行与数据迁移

仅需 API 时可以单独运行 `oss-manager.exe`。默认数据根是当前工作目录下的 `runtime`。使用启动脚本时，数据保存在解压目录的 `runtime` 下。升级前请停服并备份整个数据根，在新版本中通过 `OSS_ROOT` 指向数据副本。

| 子目录 | 用途 |
| --- | --- |
| `data/oss.db` | 原版 9 张 SQLite 表，包括配置、单账号、索引和计数器 |
| `repository/<bucket>/<project>` | 普通文件和大文件原件 |
| `temp/` | 头像、上传暂存文件和 `big-file/<upload_id>/chunks/*.part` |
| `trash/` | 文件、项目和桶的回收站实际内容 |
| `log/` | `oss.log`、`web.log` 和 `error.log` |

接入旧数据时，先停止 Java 服务并备份完整数据根。建议在副本中试运行，保留数据库、文件目录、回收站和未完成分片的相对位置。不要让两个服务同时写同一个数据根。示例假定已经把副本放到 `D:\oss-data-copy`。

```powershell
.\oss-manager.exe --oss.root=D:\oss-data-copy --server.address=127.0.0.1 --server.port=4123 --oss.ipc.enabled=false
```

登录后在系统管理页检查数据一致性。检查会按文件计算 MD5，大目录可能耗时。若地址或端口变更，头像链接可在链接一致性页面验证密码后修正。文件和分享的 URL 由当前服务地址生成。保留原始备份，直到确认文件、分享、分片与回收站均可用。

## 运行设置

| 参数 | 环境变量 | 行为 |
| --- | --- | --- |
| `--oss.root=` | `OSS_ROOT` | 设置数据根 |
| `--server.address=` | `OSS_HOST` | 覆盖数据库监听地址，支持 IPv4、IPv6 和主机名 |
| `--server.port=` | `OSS_PORT` | 覆盖数据库端口。传 0 时由系统分配端口 |
| `--oss.static=` | `OSS_STATIC_DIR` | 指向仅包含公开网页资源的目录，避免指向数据根或源码目录 |
| `--oss.ipc.enabled=` | `OSS_IPC_ENABLED` | Windows 默认开启，设为 `false` 关闭 |
| `--oss.ipc.pipe=` | `OSS_PIPE` | 默认 `\\.\pipe\oss-manager.control`，同机并行测试使用不同管道名 |
| `--oss.ipc.max-frame-bytes=` | `OSS_IPC_MAX_FRAME_BYTES` | 默认 64 MiB |

命令行选项优先于环境变量。数据库中的监听设置在重启后生效。若将 `server_config.enabled` 设为 0，HTTP 会在下次启动时关闭。Windows 可通过 IPC 修改配置。

## 兼容性和有意调整

- 保留 Java 控制器的 60 个方法与路径组合。响应采用 `ok/data` 或 `ok/error`，字段使用 snake_case，认证头为 `X-OSS-Token`。API 细节见 [原版 HTTP 文档](../docs/oss-manager-api.md)，Windows 客户端见 [原版管道协议](../docs/ipc-protocol.md)。
- 账号密码沿用 PBKDF2-HMAC-SHA256、100000 轮、16 字节盐和 32 字节摘要。登录复用未过期令牌，续期会签发新令牌。
- **新数据库默认只监听 localhost。** Java 首次初始化会尝试探测局域网地址。需要局域网访问时可在创建账号后更改监听地址。已有数据库使用原有设置。
- **第二次修改密码和 IPC 重置账号默认被拒绝**，返回 `OSS-016`。原版这两项操作会清空数据。确实需要清空时，必须同时在启动环境中显式设置 `OSS_ALLOW_RESET=true`，并在相应 JSON 请求体或 IPC 的 `args` 中传入 `confirm_delete_all: true`。旧版前端或 CLI 未传此字段时无法执行清空。仅在受控环境中短时开启，操作后关闭。重置清空业务表、文件、回收站与临时数据，保留日志。
- 头像按实际图片内容校验。内联预览设置浏览器沙箱，限制上传文件中的脚本执行。分享、普通文件和头像均支持流式读取。
- 同一目录多次移入回收站时，按删除时间区分各次记录。旧数据中如果有无法安全区分的同名记录，操作会返回冲突并回滚。
- SQLite 事务配合文件移动撤销记录，在一般写入失败时回滚。断电、进程强制终止等情况下无法保证数据库和文件系统一起提交，可通过一致性检查定位异常。

## 代码结构

| 模块 | 职责 |
| --- | --- |
| `main.rs`、`http.rs`、`ipc.rs` | 服务启动、原网页托管、HTTP 和 Windows 命名管道协议 |
| `service.rs` | 两种协议的公共鉴权、操作分发和阻塞任务调度 |
| `store.rs`、`schema.sql` | SQLite、事务、ID、路径与文件回滚 |
| `user.rs`、`config.rs`、`spaces.rs` | 账号、运行配置、桶和项目 |
| `transfer.rs`、`files.rs`、`big.rs`、`types.rs` | 流式上传、URL 导入、下载、预览、头像、分片与文件类型 |
| `share.rs`、`trash.rs`、`system.rs` | 分享、回收站、状态及一致性检查 |
| `error.rs` | HTTP 状态和 OSS 业务错误映射 |

网络上传先流式写入临时文件，在提交阶段重新校验身份和大小。SQLite 写事务串行化查重、分配 ID、更新索引和分享计数。分片合并按块执行，并校验大小和可选的 MD5。合并期间会占用写事务，特别大的任务可能使其他写请求等待。

## GitHub Actions 构建和验证

推送 Rust 代码、原版接口或网页变更到 `dev` 时，GitHub 托管的 Windows x64 运行器执行格式检查、Clippy、发布模式测试和构建。也可以在 **Actions → Rust backend → Run workflow** 选择 `dev` 手动触发。首次使用 Fork 时如果 Actions 尚未启用，需要仓库所有者先在 Actions 页面启用。成功后保留下载包 30 天。

- 路由测试读取 Java 控制器和原前端构建产物，比对请求方法与路径。
- 集成测试使用临时数据根、随机本机端口和独立管道，覆盖 Java 建表语句与密码兼容性、令牌、配置、上传、预览、分享计数竞争、回收站恢复、重启续传、URL 上传、头像、故障回滚和 Windows 管道。
- 打包后使用 Chrome 打开原版登录页，创建临时账号，登录并检查用户资料与文件管理页。该测试只覆盖初始流程，迁移生产数据前仍需用副本验收。
