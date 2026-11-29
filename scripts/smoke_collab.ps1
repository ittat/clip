# 变更集冒烟测试：在样例工程的临时副本上走一遍 propose → commit → review → history。
# 用法（在仓库根目录）：powershell -ExecutionPolicy Bypass -File scripts\smoke_collab.ps1
# clip 输出 UTF-8；PowerShell 5.1 默认按系统代码页（GBK）解码，中文会乱码、JSON 会解析失败
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
$root = Split-Path -Parent $PSScriptRoot
$logs = Join-Path (Split-Path -Parent $root) "logs"
$proj = Join-Path (Split-Path -Parent $root) "tmp_smoke"
New-Item -ItemType Directory -Force -Path $logs | Out-Null
Set-Location $root
if (Test-Path $proj) { Remove-Item -Recurse -Force $proj }
Copy-Item -Recurse golden\fixtures\min_explainer $proj
cargo build -q -p clip
$clip = Join-Path $root "target\debug\clip.exe"
$log = Join-Path $logs "5_smoke.txt"

function Step($title, $argv) {
    "===== $title" | Out-File -Append -Encoding utf8 $log
    $out = & $clip @argv 2>&1 | Out-String
    "$out(exit=$LASTEXITCODE)" | Out-File -Append -Encoding utf8 $log
    return $out
}

"" | Out-File -Encoding utf8 $log
$a = Step "低风险：AI 调停顿" @("propose", $proj, "--op", "set S2.b2.pause 0.8s", "--by", "ai", "--json")
$idA = ($a | ConvertFrom-Json).id
Step "提交（直接生效）" @("commit", $proj, $idA) | Out-Null
Step "重复提交（幂等）" @("commit", $proj, $idA) | Out-Null
$b = Step "中风险：AI 换镜头" @("propose", $proj, "--op", "swap S2.b1.visual[0] shot:A.1", "--by", "ai", "--intent", "换成中景", "--json")
$idB = ($b | ConvertFrom-Json).id
Step "提交（进入审阅）" @("commit", $proj, $idB) | Out-Null
Step "待审阅列表" @("review", $proj) | Out-Null
Step "人接受" @("review", $proj, "accept", $idB) | Out-Null
Step "禁止：删 must 词" @("propose", $proj, "--op", "remove S2.b1", "--by", "ai") | Out-Null
Step "不支持：retext" @("propose", $proj, "--op", "retext n:S2.1 abc", "--by", "ai") | Out-Null
Step "上手说明" @("onboard", $proj) | Out-Null
Step "压缩视图" @("view", $proj) | Out-Null
Step "压缩视图（限 300 字）" @("view", $proj, "--max-chars", "300") | Out-Null
Step "S2 细节" @("view", $proj, "--ref", "S2") | Out-Null
Step "候选镜头" @("query", $proj, "S2.b1.visual[1]") | Out-Null
# 制造冲突：S2.b2 的 B-roll 改为人工固定 6s（同 G-05）
$cf = Join-Path $proj "content.yaml"
$t = [IO.File]::ReadAllText($cf)
[IO.File]::WriteAllText($cf, $t.Replace("role: b-roll, fit: fill}", "role: b-roll, fit: fixed, len: 6s}"))
Step "待决队列" @("queue", $proj) | Out-Null
Step "同步队列" @("queue", $proj, "sync") | Out-Null
$c = Step "AI 回答：ov2 跟着动作走" @("answer", $proj, "q:anchor_diverged:ov2", "B", "--by", "ai", "--json")
$idC = ($c | ConvertFrom-Json).id
Step "提交（进入审阅）" @("commit", $proj, $idC) | Out-Null
Step "人接受" @("review", $proj, "accept", $idC) | Out-Null
Step "回答后的队列" @("queue", $proj) | Out-Null
Step "历史" @("history", $proj) | Out-Null
Step "改完的工程仍然有效" @("validate", $proj) | Out-Null
foreach ($f in @("content.yaml", "overrides.yaml", "queue.yaml")) {
    "===== $f" | Out-File -Append -Encoding utf8 $log
    Get-Content -Encoding utf8 (Join-Path $proj $f) | Out-File -Append -Encoding utf8 $log
}
Write-Host "冒烟日志：$log"
