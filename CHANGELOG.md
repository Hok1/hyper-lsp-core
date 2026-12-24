# API 变更记录

## 0.1.2

- 使用同一 Budget 的共享运行时可在额度紧张时回收其他工作区未被读者持有的事实。保留工作区、授权及会话隔离，忙碌的工作区不会阻塞回收。
- 全局磁盘清点计入受保护文件，跳过未知格式并继续回收合法闲置库，修复 SQLite 只读探测后残留 WAL 和共享内存文件的问题。
- [验收及边界](docs/resource-candidate.md)。不改变公共 API、H1、基础文本计费方式或持久化格式。

## 0.1.1

- 新增 shared::Runtime、会话内可见文件枚举、分提供者文件事实、在途合并、资源租约与读权限检查。保留 H1、Hosted 和 CLI 接口。
- Windows x64 启用 sqlite 可选用 open_cached、cache_stats 和 try_revoke。授权代次和独立缓存目录要求见[迁移说明](docs/persisted-facts.md)。旧缓存不自动导入。
- GitHub Release 提供源 crate、Windows x64 夹具 CLI、SHA-256 清单及来源证明。没有发布到 crates.io。

## 0.1.0 开发版

- 首次实现 H1 草案 Rust 接口。[公共类型与 LanguageProvider](src/lib.rs)、[HostServices 与逻辑记录](src/host.rs)、[假 Provider](src/conformance.rs)。包名 hyper-lsp-core，导入路径 hyper_lsp_core。
- 首次提交 d1cb251 供追溯。后续同版本增加交付检查、引用计数、只读授权、事件合批、受限队列和可选 sqlite、parser、cli 功能。接入请使用交接回执的完整 SHA。
- 保持 docs/contract.md 与 docs/fixtures.json 不变。Rust 接口尚未冻结。Page 的 items 当前只承载导航项，Route 独立传递。hover、路由查询及候选扩展的完整适配待联调。不得把开发版类型当作稳定 ABI。
- 未使用旧版缓存格式。首版 SQLite 使用 index-v1.sqlite，未知版本拒绝读取。未发布 crate 或标签。

## 0.1.0 运行时增量

代码提交 c3364269ae39f4f2d31e91491e23af947de7364d。保持 H1 夹具、字段和现有 trait 签名。新增可选 disk 功能、宿主索引绑定、Inventory、Worker、HotCache、Budget 计数器、符号分页、终端和 stdio 适配。导航目标必须可由当前宿主读取，只有明确授权的外部目标允许用于定义类导航。旧客户端未协商扩展时只返回确认项。

迁移先升级 Core 并验证原夹具，再由语言仓绑定真实配置和权限，最后由 Desktop 锁定一致依赖。保留 v1 逻辑记录，打开时按 revision 重建派生表。切换版本前关闭旧写入者，禁止两个版本同时管理一个缓存目录。回滚时可在独立空目录重建。
