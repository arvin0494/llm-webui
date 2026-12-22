#!/bin/sh
# Local transcription server for llm-webui voice input.
# Works on any Linux/macOS: installs whisper.cpp + ffmpeg with whatever
# package manager exists (pacman/apt/dnf/zypper/brew), or builds
# whisper.cpp from source when no package is available.
# Then in llm-webui Settings -> Voice -> Transcription server, put:
#   http://127.0.0.1:9180/v1
set -e

# Backend: cpu (default, packaged), vulkan, or cuda (built from source).
#   WHISPER_BACKEND=vulkan ./deploy/run-whisper.sh
backend="${WHISPER_BACKEND:-cpu}"
case "$backend" in cpu|vulkan|cuda) ;; *) echo "WHISPER_BACKEND must be cpu, vulkan, or cuda" >&2; exit 1;; esac

model_dir="$HOME/.local/share/whisper"
# Multilingual small (quantized, ~190 MB): base is weak on Taglish, .en
# models cannot do Tagalog at all.
model="$model_dir/ggml-small-q5_1.bin"

install_pkg() {
  # $1 = package name; returns non-zero when no known manager/package.
  if command -v pacman >/dev/null 2>&1; then sudo pacman -S --needed "$1"
  elif command -v apt-get >/dev/null 2>&1; then sudo apt-get install -y "$1"
  elif command -v dnf >/dev/null 2>&1; then sudo dnf install -y "$1"
  elif command -v zypper >/dev/null 2>&1; then sudo zypper install -y "$1"
  elif command -v brew >/dev/null 2>&1; then brew install "$1"
  else return 1; fi
}

if ! command -v ffmpeg >/dev/null 2>&1; then
  echo "Installing ffmpeg ..."
  install_pkg ffmpeg || { echo "Install ffmpeg manually, then rerun." >&2; exit 1; }
fi

if [ "$backend" != "cpu" ] || ! command -v whisper-server >/dev/null 2>&1; then
  echo "Installing whisper.cpp ($backend) ..."
  if [ "$backend" = "cpu" ] && install_pkg whisper-cpp && command -v whisper-server >/dev/null 2>&1; then
    :
  else
    # No package on this distro (e.g. Debian/Ubuntu): build from source.
    echo "No whisper-cpp package here; building from source ..."
    # GPU build dependencies (headers + shader compiler).
    if [ "$backend" = "vulkan" ]; then
      if command -v pacman >/dev/null 2>&1; then sudo pacman -S --needed vulkan-headers shaderc spirv-headers
      elif command -v apt-get >/dev/null 2>&1; then sudo apt-get install -y libvulkan-dev glslang-tools spirv-headers
      elif command -v dnf >/dev/null 2>&1; then sudo dnf install -y vulkan-headers shaderc glslang
      elif command -v zypper >/dev/null 2>&1; then sudo zypper install -y vulkan-devel shaderc glslang
      fi
    fi
    src="$HOME/.local/src/whisper.cpp"
    command -v git >/dev/null 2>&1 || install_pkg git
    command -v cmake >/dev/null 2>&1 || install_pkg cmake
    if [ ! -d "$src" ]; then
      mkdir -p "$(dirname "$src")"
      git clone --depth 1 https://github.com/ggml-org/whisper.cpp "$src"
    fi
    case "$backend" in
      vulkan) gpu_flag="-DGGML_VULKAN=ON" ;;
      cuda)   gpu_flag="-DGGML_CUDA=ON" ;;
      *)      gpu_flag="" ;;
    esac
    cmake -S "$src" -B "$src/build-$backend" -DCMAKE_BUILD_TYPE=Release $gpu_flag
    # Parallel jobs = physical cores (not SMT threads); fallback threads-1.
    jobs=$(lscpu -p=CORE 2>/dev/null | grep -v '^#' | sort -u | wc -l)
    if [ "$jobs" -lt 1 ] 2>/dev/null; then
      jobs=$(( $(nproc 2>/dev/null || echo 2) - 1 ))
      [ "$jobs" -lt 1 ] && jobs=1
    fi
    cmake --build "$src/build-$backend" -j "$jobs" --target whisper-server
    mkdir -p "$HOME/.local/bin"
    cp "$src/build-$backend/bin/whisper-server" "$HOME/.local/bin/whisper-server-$backend"
    PATH="$HOME/.local/bin:$PATH"
  fi
fi
# Prefer the backend-specific build when one exists.
if [ -x "$HOME/.local/bin/whisper-server-$backend" ]; then
  whisper_bin="$HOME/.local/bin/whisper-server-$backend"
else
  whisper_bin="whisper-server"
fi

if [ ! -f "$model" ]; then
  mkdir -p "$model_dir"
  echo "Downloading $model ..."
  if command -v curl >/dev/null 2>&1; then
    curl -L -o "$model.part" \
      "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin"
  else
    wget -O "$model.part" \
      "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin"
  fi
  mv "$model.part" "$model"
fi

echo "Transcription server: http://127.0.0.1:9180/v1"
echo "Put that in llm-webui Settings -> Voice -> Transcription server."
# --inference-path makes it answer the OpenAI route llm-webui calls.
# --convert (needs ffmpeg) accepts the WebM/Opus audio browsers record;
# without it only WAV works. --language auto handles Taglish.
exec "$whisper_bin" \
  -m "$model" \
  --host 127.0.0.1 --port 9180 \
  --inference-path /v1/audio/transcriptions \
  --convert \
  --language auto
