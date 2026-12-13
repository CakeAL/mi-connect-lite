
$ErrorActionPreference = 'Stop'
$cred = Get-Content "$env:USERPROFILE\.dsh\.credentials.yaml" -Raw
$line = ($cred -split "\r?\n" | Where-Object { $_ -match '^\s*CELESTIA_API_KEY:' } | Select-Object -First 1)
$key = ($line -replace '^\s*CELESTIA_API_KEY:\s*','').Trim()
$base = 'https://newapi.celestia.ac.cn/v1'

function Try-Call($label, $url, $json) {
  try {
    $resp = Invoke-WebRequest -Uri $url -Method Post -Headers @{ Authorization = ('Bearer ' + $key); 'Content-Type' = 'application/json'; 'Accept' = 'application/json' } -Body $json -TimeoutSec 120 -UseBasicParsing
    Write-Output ("=== " + $label + " -> " + $resp.StatusCode + " ctype=" + $resp.Headers['Content-Type'])
    $t = $resp.Content
    if ($t.Length -gt 1200) { $t = $t.Substring(0, 1200) + '...[trunc]' }
    Write-Output $t
  } catch {
    $ex = $_.Exception
    $body = ''
    if ($ex.Response) {
      try {
        $sr = New-Object System.IO.StreamReader($ex.Response.GetResponseStream())
        $body = $sr.ReadToEnd()
      } catch { }
      Write-Output ("=== " + $label + " -> " + [int]$ex.Response.StatusCode + " " + $ex.Response.ContentType)
    } else {
      Write-Output ("=== " + $label + " -> EXC " + $ex.Message)
    }
    if ($body.Length -gt 1200) { $body = $body.Substring(0, 1200) + '...[trunc]' }
    Write-Output $body
  }
  Write-Output ''
}

$respBody = @{
  model = 'qwen-3.8-27b'
  input = @(@{ role = 'user'; content = @(@{ type = 'input_text'; text = 'hi' }) })
  stream = $false
} | ConvertTo-Json -Depth 8
Try-Call 'responses qwen stream=false' ($base + '/responses') $respBody

$respBody2 = @{
  model = 'qwen-3.8-27b'
  input = @(@{ role = 'user'; content = @(@{ type = 'input_text'; text = 'hi' }) })
  stream = $true
} | ConvertTo-Json -Depth 8
Try-Call 'responses qwen stream=true' ($base + '/responses') $respBody2

$chatBody = @{
  model = 'qwen-3.8-27b'
  messages = @(@{ role = 'user'; content = 'hi' })
  stream = $false
} | ConvertTo-Json -Depth 8
Try-Call 'chat qwen stream=false' ($base + '/chat/completions') $chatBody

$chatBody2 = @{
  model = 'qwen-3.8-27b'
  messages = @(@{ role = 'user'; content = 'hi' })
  stream = $true
} | ConvertTo-Json -Depth 8
Try-Call 'chat qwen stream=true' ($base + '/chat/completions') $chatBody2

$dsBody = @{
  model = 'deepseek-v4.1-flash-1017'
  input = @(@{ role = 'user'; content = @(@{ type = 'input_text'; text = 'hi' }) })
  stream = $true
} | ConvertTo-Json -Depth 8
Try-Call 'responses deepseek stream=true' ($base + '/responses') $dsBody
