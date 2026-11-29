# MCP 冒烟测试：把一组固定的请求喂给 clip mcp，响应写到 logs\6_mcp.txt。
# 用法（在仓库根目录）：scripts\smoke_mcp.ps1
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
$root = Split-Path -Parent $PSScriptRoot
$logs = Join-Path (Split-Path -Parent $root) "logs"
$proj = Join-Path (Split-Path -Parent $root) "tmp_mcp"
New-Item -ItemType Directory -Force -Path $logs | Out-Null
Set-Location $root
if (Test-Path $proj) { Remove-Item -Recurse -Force $proj }
Copy-Item -Recurse golden\fixtures\min_explainer $proj
cargo build -q -p clip
$clip = Join-Path $root "target\debug\clip.exe"
$log = Join-Path $logs "6_mcp.txt"
# 用 cmd 重定向：stdin 原样喂进去，stdout / stderr 原样写文件
cmd /c "`"$clip`" mcp `"$proj`" < scripts\smoke_mcp.jsonl > `"$log`" 2> `"$log.stderr`""
"(exit=$LASTEXITCODE)" | Out-File -Append -Encoding utf8 $log
Write-Host "MCP 冒烟日志：$log"
