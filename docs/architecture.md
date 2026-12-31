# FlowBench（流工台）架构文档

## 1. 总体架构

FlowBench 是一个**本地优先（Local-First）、后台常驻、单二进制交付**的多 Agent 自动化研发工作台，核心由单一后台守护进程 `flowbenchd`（内嵌编译后的 React SPA）与控制命令行 `flowbench` 组成。

```text
GitHub Search API (ETag + 速率感知) ──▶ flowbench-github ──▶ flowbench-store (SQLite WAL)
                                                                       │
                                                                       ▼
                                                            flowbench-orchestrator
                                                              ├── flowbench-git (Worktree 隔离 + .flowbench/ exclude)
                                                              ├── flowbench-agent (claude/codex/agy/opencode/custom)
                                                              │     ├── 跳过 CodeMux shim & 净化环境变量
                                                              │     ├── 进程组 setsid/killpg 优雅终止
                                                              │     └── 实时 NDJSON 解析 & Session ID / 终端恢复命令
                                                              └── L1 SQLite + L2 JSONL/SSE + L3 progress.json Watcher
                                                                       │
                                                                       ▼
                                                            flowbenchd (Axum REST/SSE + Embedded React SPA)
                                                              └── 默认监听 127.0.0.1:1024 (支持热切换端口)
```

## 2. Workspace Crate 分层

| Crate | 职责 |
| --- | --- |
| `flowbench-core` | 领域模型、卡点多方案数据结构、端口配置优先级与校验、加权进度算法、MiniJinja 渲染引擎与完整内置 Goal Prompt 模板库 |
| `flowbench-store` | SQLite WAL 持久化、迁移脚本、WorkItem/StageRun/DecisionBlocker/Checkpoint 状态守卫与批量暂停/恢复/取消事务 |
| `flowbench-agent` | 四款真实 Agent CLI (`claude`/`codex`/`agy`/`opencode`) + 自定义模板适配器、CodeMux shim 跳过、环境净化、NDJSON 实时流解析、动态模型探测与进程组优雅管控 |
| `flowbench-github` | 原生 GitHub Search Query 规范化 (`repo:` 补全、`@me` 展开、`is:issue` + 响应侧排除 PR)、ETag 304、速率退避、Webhook HMAC-SHA256 验签与 PR/评论交付 |
| `flowbench-feishu` | 通过官方 `lark-cli` 访问飞书表格：链接白名单校验、单元格 / 浮动图 / 合并单元格归一化、截断续读、图片下载与错误提示。只封装固定的命令，唯一的写操作是「单元格仍为预期文字时替换」，不提供通用执行入口 |
| `flowbench-git` | 按仓库串行加锁防 `.git/config` 竞争的并发 Worktree 管理、`.flowbench/` 排除、实时统一 Diff/Stat 采集与显式推送 |
| `flowbench-orchestrator` | 并发调度器、4 阶段流水线状态机（Analysis → Plan → Implement → Verify）、全阶段卡点自动暂停、Verify Fix-Loop、L3 文件监听与 SSE 事件广播 |
| `flowbench-service` | macOS LaunchAgent (`dev.flowbench.flowbenchd`, Aqua 会话 + 净化 `PATH`)、Linux `systemd --user`、Windows 自启及本地终端/浏览器唤起 |
| `flowbenchd` | 单守护进程入口、DNS Rebinding / 非回环 Bearer Token 安全中间件、监听端口热重绑、完整 `/api/v1/*` REST/SSE 接口与 `rust-embed` 内嵌前端 |
| `flowbench-cli` | 控制命令 `flowbench`（`service` / `set-port` / `open` / `doctor` / `status` / `trigger` / `pause` / `resume` / `cancel`） |

## 3. 核心状态机与安全约束

1. **全阶段卡点强暂停**：`Preparing` / `Analysis` / `Plan` / `Implement` / `Verify` 任意阶段检出卡点（或遭遇超时/运行失败/达到最大自动修复次数），当前 Issue 立即进入 `paused_for_decision` 并阻止后续阶段执行；其他互不依赖的 Issue 各自拥有独立 Worktree，继续并发推进。
2. **卡点态启停守卫**：处于 `paused_for_decision` 状态的任务严禁手动暂停或手动恢复（REST API 返回 `409 Conflict`；批量 `pause-all` / `resume-all` 自动跳过并在响应 `skipped_decision_ids` 中报告）。
3. **永不删记录与防重触发**：单条或批量暂停、恢复、取消仅变更状态并优雅终止进程组，严格保留数据库记录、阶段日志、卡点方案、Worktree 与终端恢复命令；已取消的 Issue 不会被后续 GitHub 轮询自动重新入队。
4. **端口配置优先级**：`--host/--port` > `FLOWBENCH_HOST`/`FLOWBENCH_PORT` > `config.toml` > 默认 `127.0.0.1:1024`。非回环监听（如 `0.0.0.0`）自动强制启用 Bearer Token 鉴权。
5. **外部协助挂起**：卡点方案若要由本仓库之外的人先完成工作，Agent 会在方案的 `external_assist` 中写明协助方、请求内容、依据和完成标准。选中这类方案并提交后，决策照常记录，任务转为 `waiting_external`，任务页持续显示可复制的协助内容；恢复时重跑提出卡点的阶段，并带上原决策与用户补充的答复。提交时若指定了 `resume_target_override`，则不等待、直接继续。这类方案不参与低风险自动采纳。
6. **需外部处理与转交**：分析阶段证实问题完全由外部系统负责、本仓库无需任何改动时，Agent 输出 `decision: "out_of_scope"` 并在 `external_handling` 中写明处理方、请求、依据和完成标准。任务跳过后续阶段，自动转为 `external_handling`（需外部处理，列在「已搁置」）并发出通知；用户在「转交」弹窗中复制内容发给对方，确认后调用 `POST /work-items/{id}/complete-handover` 转为 `handed_over`（已转交，列在「已结束」，可归档）。内容不完整、分析阶段启用了人工门禁，或任务曾得出此结论后又被重新处理时，改为提出确认卡点。用户在 Analysis / Plan 阶段选中的方案若全部标有 `external_assist.closes_task`，任务同样转为 `external_handling`。两种状态都可重新处理，不会触发飞书表格的状态回写。
7. **限额自动切换与跨 Agent 接力**：每个流水线阶段（及 `import_enrich`）支持配置任意长度的有序 Agent 优先级列表（`spec` + `fallback_specs`）。**仅在触发限额 / 配额耗尽时**自动切换：将受限 Agent/模型写入持久化共享冷却池 `agent_cooldowns`（优先读取精确 `resetsAt` 时间戳），若中途已产生进展或代码改动则将清洗后的会话交接摘录写入 `.flowbench/runs/<run_id>/handoff_transcript.md` 并附带 Worktree 现场交由下一优先级 Agent 接力续跑；当所有候选均处于冷却时，任务自动进入 `waiting_quota` 释放并发槽位并在冷却到期或手动解除冷却后自动唤醒继续执行。超时、权限被拒、普通崩溃与业务卡点不触发切换。

## 4. 从在线表格导入任务

导入由 `flowbench-orchestrator::imports::ImportService` 驱动，规则（筛选、前缀、重复与信息不全判断、正文拼接）是 `flowbench-core::imports` 中的纯函数，以服务端结果为准，前端只做即时预览。

- **数据**：`import_sessions` / `import_rows` 保存向导进度，刷新或重启后可继续，7 天未操作自动清理；`import_records` 记录每行导入过的任务，任务删除后关联置空，因此编号复用不会误判；`import_profiles` 按表头组合记住列设置。
- **任务**：`source_kind` 仍为 `problem`，`html_url` 指向来源工作表。创建任务、写入导入记录与标记行在同一事务内完成，失败后重试不会重复创建。提交前会再查一次重复，发现新的重复返回 409 并退回重复确认。
- **重复判断**：`detect_duplicates` 把本次的所有行与同一文档的 `import_records` 比对，依据是内容指纹（`fingerprint`）和导入时的三列原文（`row_key`，早期记录取自 `status_target`，都没有时只比指纹），不使用行号；三列的比较规则与状态回写定位行时相同。内容一致的优先判定为已导入，不参与“多行对应同一记录”的判断。没有命中记录时，再比较标题是否与仓库中其他任务相同。
- **图片**：并发 4 下载到 `uploads/`，未完成的导入所引用的图片不会被孤儿清理删除。导出权限被拒时提示原因，不改走预览接口。
- **Agent 补全**：在临时的 detached worktree 中以只读权限逐行运行（并发 2、超时 5 分钟、可取消），不占用流水线并发，结束后删除 worktree。Agent 及备选优先级取自流水线配置的 `import_enrich` / `import_enrich_fallbacks`（支持仓库独立配置），未设置时跟随「分诊分析」阶段的优先级链，单次导入可临时更换；共用全局 `agent_cooldowns` 冷却池，全部候选限额时进入 `waiting_quota` 等待到期自动恢复。结果必须经用户审核才能导入，推断内容会写入任务的「补全说明」。
- **状态回写**：导入时选定的状态列、表头、列设置与问题描述、复现步骤、期望表现三列原文保存在 `import_records.status_target`。任务状态写入数据库时，同一把锁内把新阶段标记为待回写（`status_phase` / `status_pending`），因此重启不会丢失；后台每 3 秒逐条处理。写入前重新读取工作表，依次核对表头、行内容（不看行号，依次按三列全部一致、问题描述一致、复现步骤和期望表现一致定位；同一规则命中多行即为冲突）、是否合并单元格、当前值，并以文档 revision 确认期间没有编辑；写入使用整格匹配的替换命令，由飞书再比对一次，最后重新读取整张表，确认改到的仍是同一行，发现行在写入瞬间移动时提示人工检查。条件不符时跳过，访问失败时按 1 / 5 / 15 / 60 / 240 分钟重试，都不影响流水线。
- **进度**：通过 SSE 事件 `import_session_updated` 推送。
