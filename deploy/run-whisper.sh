#!/bin/sh
# Local transcription server for llm-webui voice input.
# Works on any Linux/macOS: installs whisper.cpp + ffmpeg with whatever
# package manager exists (pacman/apt/dnf/zypper/brew), or builds
# whisper.cpp from source when no package is available.
# Then in llm-webui Settings -> Voice -> Transcription server, put:
#   http://127.0.0.1:9180/v1
set -e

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

if ! command -v whisper-server >/dev/null 2>&1; then
  echo "Installing whisper.cpp ..."
  if ! install_pkg whisper-cpp 2>/dev/null && ! command -v whisper-server >/dev/null 2>&1; then
    # No package on this distro (e.g. Debian/Ubuntu): build from source.
    echo "No whisper-cpp package here; building from source ..."
    src="$HOME/.local/src/whisper.cpp"
    command -v git >/dev/null 2>&1 || install_pkg git
    command -v cmake >/dev/null 2>&1 || install_pkg cmake
    if [ ! -d "$src" ]; then
      mkdir -p "$(dirname "$src")"
      git clone --depth 1 https://github.com/ggml-org/whisper.cpp "$src"
    fi
    cmake -S "$src" -B "$src/build" -DCMAKE_BUILD_TYPE=Release
    cmake --build "$src/build" -j --target whisper-server
    mkdir -p "$HOME/.local/bin"
    cp "$src/build/bin/whisper-server" "$HOME/.local/bin/"
    PATH="$HOME/.local/bin:$PATH"
  fi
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
exec whisper-server \
  -m "$model" \
  --host 127.0.0.1 --port 9180 \
  --inference-path /v1/audio/transcriptions \
  --convert \
  --language auto
