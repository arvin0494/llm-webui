# Local transcription server for llm-webui voice input (Windows).
# Run:  powershell -ExecutionPolicy Bypass -File .\run-whisper.ps1
# Then in llm-webui Settings -> Voice -> Transcription server, put:
#   http://127.0.0.1:9180/v1
$ErrorActionPreference = 'Stop'

# Backend: cpu (default), cuda, or vulkan (no official Windows build;
# falls back to cpu).  $env:WHISPER_BACKEND = 'cuda'; .\run-whisper.ps1
$backend = if ($env:WHISPER_BACKEND) { $env:WHISPER_BACKEND } else { 'cpu' }
if ($backend -eq 'vulkan') {
  Write-Host 'No official Vulkan Windows build; using cpu. (Linux script builds Vulkan.)'
  $backend = 'cpu'
}

$root  = Join-Path $env:LOCALAPPDATA 'whisper'
$model = Join-Path $root 'ggml-small-q5_1.bin'   # multilingual, ~190 MB, Taglish-capable
New-Item -ItemType Directory -Force $root | Out-Null

if (-not (Get-Command ffmpeg -ErrorAction SilentlyContinue)) {
  Write-Host 'Installing ffmpeg via winget ...'
  winget install --id Gyan.FFmpeg -e --accept-source-agreements --accept-package-agreements
  $env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' +
              [Environment]::GetEnvironmentVariable('Path','User')
}

$server = Get-ChildItem -Path $root -Recurse -Filter 'whisper-server.exe' -ErrorAction SilentlyContinue |
          Select-Object -First 1
if (-not $server) {
  Write-Host 'Downloading whisper.cpp (official Windows build) ...'
  $rel = Invoke-RestMethod 'https://api.github.com/repos/ggml-org/whisper.cpp/releases?per_page=30'
  $pattern = if ($backend -eq 'cuda') { 'whisper-bin-win-cuda-*-x64.zip' } else { 'whisper-bin-x64.zip' }
  $asset = $rel.assets | Where-Object { $_.name -like $pattern } | Select-Object -First 1
  if (-not $asset) { throw "$pattern not found in recent releases" }
  $zip = Join-Path $root 'whisper-bin-x64.zip'
  Invoke-WebRequest $asset.browser_download_url -OutFile $zip
  Expand-Archive $zip -DestinationPath $root -Force
  $server = Get-ChildItem -Path $root -Recurse -Filter 'whisper-server.exe' | Select-Object -First 1
}

if (-not (Test-Path $model)) {
  Write-Host "Downloading $model ..."
  Invoke-WebRequest 'https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin' `
    -OutFile "$model.part"
  Move-Item "$model.part" $model
}

Write-Host 'Transcription server: http://127.0.0.1:9180/v1'
Write-Host 'Put that in llm-webui Settings -> Voice -> Transcription server.'
# --inference-path answers the OpenAI route llm-webui calls; --convert
# (ffmpeg) accepts browser WebM/Opus; --language auto handles Taglish.
& $server.FullName -m $model --host 127.0.0.1 --port 9180 `
  --inference-path /v1/audio/transcriptions --convert --language auto
