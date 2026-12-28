# 就绪查询的架构验收

## 谁证明可用

Desktop 管理授权根、工作树、授权代次、编辑生命周期与监听覆盖。首遍枚举及内容校准应先安排监听并完整接续变更，直到没有遗漏、挂起写者或代次回退。不能证明覆盖的盘或目录不得进入可信就绪状态。单独存在 watcher、事件序号未变、文件大小或修改时间相同均不足以证明。重启、断连、根切换、重新授权、无法配对的改名、监听成功返回零字节或 ERROR_NOTIFY_ENUM_DIR 均先让旧绑定永久失效。重新枚举与核对正文后绑定新世代。宿主适配器实际注入这些返回值，不能只测试事件名称。正常外部新增、删除、替换、同长写、改名两端都必须更新清单和受影响的反向依赖。

Core 负责同一授权域内的持久事实、版本、候选覆盖、草稿遮蔽、失效与交付复核。当前 WorkspaceFiles::current 默认值不构成可信凭证。即使文件名和版本相同也不得复活旧会话或游标。失去覆盖时拒绝旧请求，重新校准或在当前授权范围完整求解，真实不确定则 Partial。禁止凭未命中断言不存在。候选必须由当前内容摘要、分析器、配置、语义角色和覆盖代次共同支持。没有这些证据时继续核验源文件并如实记录耗时。撤权先阻断读与交付，无需等清盘。草稿只影响对应会话，不能写入已保存分区。

各语言 Provider 负责语义、候选必要性及完整求解，不能私建持久库、绕过 Host 访问源码，或用符号声明代替继承、调用、生成成员、配置和未知范围。缺少投影时按需完整求解，结果逐目标校验，旧页 Stale 后从新请求第一页开始。禁止因规模、累计字节或速度目标截断。

## 外部可复用验证

从同一已审核 Core 提交使用 tools/architecture。运行：

    python -B tools/architecture/test_gate.py
    python -B tools/architecture/gate.py oracle.json query.jsonl

oracle.json 是独立审查的对象，以唯一 case 为键。每个值含 language（java、rust、web）、stage、inventory、revision、status、required（相关 ID 列表）、changed（实际变化或须重算的依赖）、rows（含尾页的有序真值）。按需提供 reason 和 pair。每个 pair 在两种无关规模上共享同一相关图、结果和工作量。每个阶段提供 100 和 10,000 个无关源，另做相关依赖增长组，不规定统一的最大读取次数。实际工程另用若依、mall、AAW 和 Hadoop，不能用合成证据替代。

query.jsonl 每行一个完整查询，跨页累积且 ID 不重复。用 test_gate.py 的 control 和 test_paired_scale_and_zero_read_lost_notification 作格式示例。每个事件列表保留重复 ID，使用夹具代号，不上传私有路径或正文。

|字段|观测点|
|---|---|
|case、language、stage、inventory、revision、reason|请求和独立宿主状态，阶段为 ready、repeat、reopened、incremental、uncertain 或 rejected|
|reads、source_bytes|WorkspaceFiles::read 等取正文回调的 ID 序列和实际返回的 UTF-8 字节总数。长度是源码读取调用次数，不代表独立文件数、权限检查次数或物理 I/O|
|visited、enumerations|遍历清单、目录、候选扫描或隐藏索引遍历实际触及的文件 ID，以及目录或清单全量枚举调用数|
|hashed、parsed、loaded、hits、candidates|逐文件内容哈希、提取、访问事实的 ID 列表，事实命中数及实际候选 ID 列表。另留原始盘命中和内存命中分项|
|trusted、delivered_revision、status、complete、cursor、rows|实际可信性、交付代次、最终结果，全部页面按序比较位置和置信度，最终 cursor 为空|
|elapsed_us、private_ws_bytes|独立计时和实测进程私有工作集字节数。另存首可用、完成、CPU、租约、进程树原始样本|

每套真实接入必须在独立清单中覆盖首查、连续热查、已校准重开、same_length、add、delete、rename、draft 和无关会话、overflow、lost、restart、root、reauthorized、撤权、取消、旧页、确实缺依赖的 unknown。校准阶段单独计时，不得塞进热查或忽略冷建。验证拒绝后不能交付旧结果。门禁工具核对所给清单，清单完整性和探针覆盖须由各语言 CI 审查。零读但监听失效仍答 Complete 及正确却全读均应红。真实 UI 八类操作及 P95、冷建 20 s、100 MB 进程树预算仍需独立验证。

## Core CI 范围

- test_gate.py 对三个语言标签运行相同正反例。check_runtime.py 调用真实 Rust 会话、绑定清单及 SQLite。小夹具由外部给定候选，仅证明 Core 读取半径、失效与回退对照，不能证明语言召回或 Windows 通知适配。控制组完整读清单仍返回正确目标，必须被拒绝。
- check_io.py 对生产库运行 Clippy 有类型的调用和类型检查，并实际编译别名绕过反例。Core 的文件级例外仅用于宿主、CLI、SQLite 和响应暂存。其他仓须指定自己的入口，语义层不能共享这些例外。该检查不能证明没有 FFI、动态分发或隐藏扫描。
- check_rules.py 对 src 增量中已知高风险表达式提示审查，新增项在 product-rules.json 填写 rule、scope、unit、basis、effect、boundary 并附 path 和 statement（去除外层空格的源行）。正常分批也应解释继续条件。纯实现参数不能冒充用户批准。历史登记尚未穷尽，多行表达式、宏和间接默认值仍须人工审查。
- 两个 Windows verify 作业均执行契约和规则检查。全功能作业还执行真实 SQLite 和 Clippy 探针。工作流内失败阻断该作业，服务器 required checks 由仓库管理员另行设置。CI 通过不代表三语言端到端已通过。

## 可选宿主代次

WorkspaceFiles::trusted_epoch 默认返回 None。旧宿主不必实现任何新方法，继续完整授权遍历。current 的默认 true 仅表示回调未报告失效，不能用来证明已就绪。启用代次本身不构造候选索引，也不允许省略逐目标授权或正文校验。

宿主只能在当前授权域完整校准并能证明变化覆盖时返回 Some(epoch)。这是同一份 WorkspaceFiles 生命周期内不可重用的身份值。句柄绑定时留存代次，任何内容、路径身份、清单或权限变化均先撤销旧代次，包括新增、删除、改名两端、同长修改和外部替换。覆盖丢失立即返回 None 或令 current 为 false，恢复必须换新代次、新绑定并重启查询。不能在未覆盖的间隙前后返回同一值。存在不可检测的漏报风险时继续返回 None。普通文件监听通知、长度和时间戳不足以确证未变。

绑定已观察到一次失效后，即使宿主再次报告有效也不得复活。Core 会话版本、草稿、授权撤销检查仍独立生效，缓存写入权限没有改变。宿主需要把外部变化同步到 Core 正常保存、删除、失效事件。若要复用先前校准的结果，还必须证明派生键完整并验证同一绑定、分析器版本和配置。跨请求或跨重启的游标不得依赖文档版本相同。

复跑 `cargo test --offline --locked --test manifest`。该组只验证宿主信号与绑定生命周期。Windows 通知在实际监听层另验。
WorkspaceFiles 的 read 或 visit 主动报告 Stale 也会使该绑定永久过期。查询调用方自己的 visitor 中止不影响其他请求。current 和 trusted_epoch 可能在遍历回调中触发，必须可重入且不能等待遍历正在占用的锁。
