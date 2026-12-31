# FlowBench API：创建任务

本文供 Agent 阅读，说明如何通过 HTTP 在 FlowBench 中创建任务、附带图片并查询进度。

## 必须遵守的规则

1. **只在用户明确要求时创建任务。** 创建后任务立即入队，FlowBench 会自动启动 Coding Agent 处理仓库代码并消耗 token。不要为了测试接口而创建任务。
2. **先上传图片，再创建任务。** 创建接口不接收图片文件，只接收引用了已上传图片的 Markdown 文本。
3. **原样使用上传接口返回的 `url`。** 它是以 `/api/v1/uploads/` 开头的相对路径，不要拼接域名，也不要自己构造。
4. **不要盲目重试创建请求。** 接口不幂等，重复调用会产生重复任务。超时或结果不明时，先[查询任务](#4-查询任务)确认是否已创建。
5. **URL 中的任务 ID 必须编码。** ID 含有 `#`，要写成 `%23`。

## 连接信息

| 项 | 值 |
| --- | --- |
| 默认地址 | `http://127.0.0.1:1024` |
| API 前缀 | `/api/v1` |
| 鉴权 | 监听本机回环地址时不需要；监听其他地址（如 `0.0.0.0`）时必须携带 `Authorization: Bearer <token>` |
| 健康检查 | `GET /api/v1/health`，无需鉴权；返回的 `requires_auth` 表示是否需要 token |

- 监听回环地址时，请求的 `Host` 只能是 `127.0.0.1`、`localhost` 或 `[::1]`，否则返回 401。
- 需要 token 但没有时，向用户索取。不要把 token 写入任务描述、日志或代码。
- 环境中设置了 `http_proxy` 时，让本机请求绕过代理，例如 `curl --noproxy '127.0.0.1,localhost'`。

## 调用流程

### 1. 确认目标仓库

```bash
curl -sS http://127.0.0.1:1024/api/v1/repos |
  jq '.repositories[] | {id, full_name: (.owner + "/" + .name)}'
```

创建任务时，`repo` 填这里的 `id` 或 `owner/name`。目标仓库不在列表中时，请用户先在 FlowBench 中添加，不要改用其他仓库。

### 2. 上传图片

没有图片时跳过此步。每次请求上传一张，多张图片需多次调用。

`POST /api/v1/uploads/images`

```bash
curl -sS -X POST http://127.0.0.1:1024/api/v1/uploads/images \
  -H 'Content-Type: image/png' \
  -H 'X-Filename: error.png' \
  --data-binary @error.png
```

| 项 | 要求 |
| --- | --- |
| 请求体 | 图片的原始二进制内容。不支持 multipart 表单（`curl -F`）、base64 或 JSON |
| 格式 | PNG、JPEG、GIF、WebP，按文件内容识别，与扩展名无关。不支持 SVG |
| 大小 | 单张不超过 20 MB |
| `X-Filename` | 可选，图片的显示名称。含中文、空格等字符时必须先做 URL 编码；未编码的中文名会被忽略，名称变为 `image.<扩展名>` |

成功返回 200：

```json
{
  "id": "01MB0S7WD7P7S3CT0HEQ1FKJHD_error.png",
  "filename": "error.png",
  "stored_name": "01MB0S7WD7P7S3CT0HEQ1FKJHD_error.png",
  "path": "/<FlowBench 数据目录>/uploads/01MB0S7WD7P7S3CT0HEQ1FKJHD_error.png",
  "url": "/api/v1/uploads/01MB0S7WD7P7S3CT0HEQ1FKJHD_error.png",
  "mime_type": "image/png",
  "size_bytes": 71
}
```

后续只需要 `filename` 和 `url`，拼成 `![<filename>](<url>)`。

### 3. 创建任务

`POST /api/v1/work-items`

```bash
curl -sS -X POST http://127.0.0.1:1024/api/v1/work-items \
  -H 'Content-Type: application/json' \
  -d '{
    "repo": "owner/name",
    "title": "登录页白屏",
    "description": "等待 30 分钟后刷新，页面白屏。\n\n![error.png](/api/v1/uploads/01MB0S7WD7P7S3CT0HEQ1FKJHD_error.png)",
    "labels": ["bug"]
  }'
```

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `repo` | string | 是 | 仓库 ID 或 `owner/name` |
| `description` | string | 是 | 问题描述，支持 Markdown，不能为空白 |
| `title` | string | 否 | 省略或为空时，取描述中第一个有内容的行（跳过纯图片行和“## 问题描述”“## 复现步骤”等模板小标题），最长 80 个字符 |
| `labels` | string[] | 否 | 标签，自动去重 |
| `author` | string | 否 | 默认 `local` |

整个 JSON 请求体不能超过 2 MB。

成功返回 200 和完整的任务对象，常用字段如下：

```json
{
  "id": "01MB0S7W8ZYP1QSRH7S0CYQXC7#problem-1",
  "status": "queued",
  "title": "登录页白屏",
  "status_summary": "已添加问题描述，等待进入自动化流水线"
}
```

记录 `id`，后续查询需要使用。

**图片引用无效时接口不会报错**，任务照常创建，但图片不会作为附件交给执行任务的 Agent。以下写法均无效：

- 外部图片链接，如 `https://example.com/a.png`
- 带域名的上传地址，如 `http://127.0.0.1:1024/api/v1/uploads/...`
- base64 图片，如 `data:image/png;base64,...`
- HTML 标签，如 `<img src="...">`
- 写在代码块（三个反引号或 `~~~`）中的图片引用
- 不存在的图片文件名

### 4. 查询任务

查询单个任务（`#` 编码为 `%23`），任务对象在返回值的 `work_item` 字段中：

```bash
curl -sS 'http://127.0.0.1:1024/api/v1/work-items/01MB0S7W8ZYP1QSRH7S0CYQXC7%23problem-1' |
  jq '.work_item | {id, status, overall_progress, status_summary, pr_url}'
```

按关键词查找任务，可用于确认任务是否已创建：

```bash
curl -sS -G http://127.0.0.1:1024/api/v1/work-items \
  --data-urlencode 'search=登录页白屏' |
  jq '{scheduler_paused, items: [.work_items[] | {id, status, title, created_at}]}'
```

已归档的任务默认不返回，需要时加上 `archived=all`。

| `status` | 含义 | 应对方式 |
| --- | --- | --- |
| `queued` | 排队中 | 等待。若 `scheduler_paused` 为 `true`，说明调度已全局暂停，任务不会自动开始，应告知用户 |
| `preparing`、`analyzing`、`planning`、`implementing`、`verifying`、`integrating` | 执行中 | 等待 |
| `paused_for_decision` | 遇到卡点，等待决策 | 告知用户，由用户决策 |
| `awaiting_approval` | 等待审批 | 告知用户，由用户审批 |
| `paused_by_user`、`waiting_external` | 已手动暂停，或等待外部回复、外部协助 | 告知用户，不要自行恢复 |
| `delivered`、`completed` | 已交付、已完成 | 结束 |
| `external_handling` | 需外部处理：问题不属于本仓库，等待用户转交 | 告知用户，由用户转交并确认 |
| `handed_over` | 用户已确认转交 | 结束 |
| `failed`、`cancelled` | 失败、已取消 | 结束，并向用户说明 `status_summary` |

任务通常需要较长时间。用户没有要求跟踪进度时，创建成功后返回任务 ID 即可，不要持续轮询。

## 错误处理

业务错误返回 JSON：`{"code": "not_found", "error": "repository no/such"}`。标有「纯文本」的错误不是 JSON，解析前先检查状态码。

| 状态码 | 常见原因 | 处理方式 |
| --- | --- | --- |
| 400 | 描述为空；图片为空或格式不支持；用了 multipart 上传；JSON 语法错误（纯文本） | 修正请求 |
| 401 | 缺少 token 或 token 错误；`Host` 或 `Origin` 不是本机地址 | 检查 token 和请求地址 |
| 404 | 仓库或任务不存在；任务 ID 中的 `#` 未编码 | 重新查询仓库或任务 ID |
| 413（纯文本） | 图片超过 20 MB，或 JSON 超过 2 MB | 压缩图片或缩短描述 |
| 415（纯文本） | 创建任务时缺少 `Content-Type: application/json` | 补上请求头 |
| 422（纯文本） | 缺少必填字段或字段类型错误 | 按提示修正字段 |
| 500 | 服务端内部错误 | 将错误信息告知用户 |
| 连接失败 | FlowBench 未运行，或端口不同 | 请用户确认服务状态和地址 |

## 完整脚本

依赖 `bash`、`curl` 和 `jq`。脚本依次上传图片，将引用追加到描述末尾，然后创建任务。任何一步失败都会输出错误并以非零状态码退出。

```bash
#!/usr/bin/env bash
# 用法：create-task.sh <repo> <title> <description> [图片路径...]
# 环境变量：FLOWBENCH_URL（默认 http://127.0.0.1:1024）、FLOWBENCH_TOKEN（可选）
set -euo pipefail

BASE="${FLOWBENCH_URL:-http://127.0.0.1:1024}/api/v1"
REPO="$1"
TITLE="$2"
DESC="$3"
shift 3

call() {
  local out
  if ! out=$(curl -sS --fail-with-body --noproxy '127.0.0.1,localhost' \
    ${FLOWBENCH_TOKEN:+-H "Authorization: Bearer $FLOWBENCH_TOKEN"} "$@"); then
    printf '请求失败：%s\n' "$out" >&2
    return 1
  fi
  printf '%s' "$out"
}

for img in "$@"; do
  name=$(jq -rn --arg n "$(basename "$img")" '$n | @uri')
  resp=$(call -X POST "$BASE/uploads/images" \
    -H 'Content-Type: application/octet-stream' \
    -H "X-Filename: $name" \
    --data-binary "@$img")
  DESC+=$'\n\n'$(jq -r '"![\(.filename)](\(.url))"' <<<"$resp")
done

payload=$(jq -n --arg repo "$REPO" --arg title "$TITLE" --arg description "$DESC" \
  '{repo: $repo, title: $title, description: $description}')
item=$(call -X POST "$BASE/work-items" \
  -H 'Content-Type: application/json' \
  --data-binary @- <<<"$payload")
jq '{id, status, title}' <<<"$item"
```

调用示例：

```bash
./create-task.sh owner/name '登录页白屏' '等待 30 分钟后刷新，页面白屏。' error.png console.png
```
