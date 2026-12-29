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
