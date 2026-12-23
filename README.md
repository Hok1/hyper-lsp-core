# hyper-lsp-core

Shared Rust runtime, indexing and protocol contracts for Hyper LSP.

**共享运行时与协议 · 设计阶段**。当前仅包含开发规范、H1 契约草案和测试样例，尚无可安装的实现或已发布的 crate。

## 开发入口

1. 阅读[本仓开发任务书](docs/agents/core.md)和 [Agent 工作说明](AGENTS.md)，确认本仓边界。
2. 对照[公共契约](docs/contract.md)和 [JSON 样例](docs/fixtures.json)建立首个可重复测试。
3. 按[验收标准](docs/acceptance.md)报告性能、正确性和未支持项，按[协作手册](docs/README.md)的模板交接。

## 首个里程碑

先完成 H1 数据类型、可编译的最小 SDK、内存假宿主、假 Provider 与一致性测试。

用 fixtures.json 跑通一次定义查询，再证明过期结果被拒绝、会话覆盖互不污染。向消费者交付锁定 SHA 和可运行的最小例子。

## 跨仓协作

本仓维护 H1 的权威版本。修改公共类型前先提交最小失败样例、兼容性分析及迁移顺序。

本仓可独立开发和测试。标准协议、嵌入式使用和离线运行的职责见[协作边界](docs/README.md)。不要依赖其他仓库的浮动分支。

## License

[MIT](LICENSE)
