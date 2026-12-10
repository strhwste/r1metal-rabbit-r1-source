#!/usr/bin/env bash
# Builds the on-device speech recognizer and fetches its model: NeMo-Speech.cpp's
# `nemo-speech`, cross-compiled or native to a fully static aarch64 executable
# (the R1's rootfs names no dynamic loader), plus the Nemotron ASR model verified
# against its pinned revision, size and SHA-256. The artifacts land in out/asr
# for the flasher to place on the device's userdata; see asr/README.md.
#
# The compiler is chosen as follows: ASR_TOOLCHAIN_ROOT names an installed Arm
# GNU toolchain (aarch64-none-linux-gnu) to cross with, on any host; with it
# unset, an aarch64 Linux host builds natively with its own compiler. macOS
# builds go through the same Linux VM scripts/setupcodebase.sh sets up.
set -euo pipefail
cd "$(dirname "$0")/.."

# NeMo-Speech.cpp, NVIDIA's C++ inference engine for the Nemotron speech models,
# at the commit this was verified with; Apache-2.0.
NEIMO_URL=https://github.com/NVIDIA/NeMo-Speech.cpp
NEIMO_COMMIT=abb0523d8c9cd47737ebf0f6cbe389e5537ff0f8
# SentencePiece, built static the way NeMo-Speech.cpp's own
# scripts/build_sentencepiece_static.sh builds it, at the commit that script
# pins; the ASR library finds it under the source tree's .deps.
SPM_URL=https://github.com/google/sentencepiece.git
SPM_COMMIT=31646a467d2051eb904e0b45de3a73e91fe1c1e3
# The ASR model: nvidia/nemotron-3.5-asr-streaming-0.6b's Q8_0 GGUF at the
# pinned revision, checked by size and SHA-256 before it is kept. NVIDIA
# Open Model Data Warehouse License 1.1.
MODEL_URL=https://huggingface.co/nvidia/nemotron-3.5-asr-streaming-0.6b/resolve/1c8deaecc64b91f034d73e08dd8b64625eb3395d/nemotron-3.5-asr-streaming-0.6b.q8_0.gguf
MODEL_NAME=nemotron-3.5-asr-streaming-0.6b.q8_0.gguf
MODEL_BYTES=741548352
MODEL_SHA256=a5c435f294eea8f88ce68dd27b8c3bfea7f777cb2fbba04fcd30eaa555f429ae

DEPENDENCIES=dependencies
NEIMO_DIR=$DEPENDENCIES/NeMo-Speech.cpp
OUT=out/asr
JOBS=${JOBS:-8}
# The one patch this build carries: the ASR library's type made configurable so
# it links into nemo-speech statically (see asr/patches/README.md).
PATCH=$PWD/asr/patches/nemo-speech-static-asr-lib.patch

missing=()
for tool in git cmake ninja curl; do
    command -v "$tool" > /dev/null || missing+=("$tool")
done
if (( ${#missing[@]} )); then
    echo "missing: ${missing[*]}" >&2
    exit 1
fi

# The checksum a file is verified by, whichever of the two names the host knows.
sha256() {
    if command -v sha256sum > /dev/null; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

# The compiler: a cross toolchain where one is named, the host's own where the
# host is the target, and nothing else.
toolchain_file=()
if [[ -n ${ASR_TOOLCHAIN_ROOT:-} ]]; then
    ls "$ASR_TOOLCHAIN_ROOT"/bin/aarch64-none-linux-gnu-gcc* > /dev/null 2>&1 || {
        echo "ASR_TOOLCHAIN_ROOT=$ASR_TOOLCHAIN_ROOT holds no aarch64-none-linux-gnu-gcc" >&2
        exit 1
    }
    toolchain_file=("-DCMAKE_TOOLCHAIN_FILE=$PWD/asr/toolchain-aarch64.cmake")
elif [[ $(uname -s) == Linux && $(uname -m) == aarch64 ]]; then
    :
else
    echo "set ASR_TOOLCHAIN_ROOT to an Arm GNU toolchain to cross build (see asr/README.md)" >&2
    exit 1
fi

# NeMo-Speech.cpp at its pinned commit, fetched once and kept for rebuilds.
if [[ ! -d $NEIMO_DIR/.git ]]; then
    git clone --filter=blob:none --no-checkout "$NEIMO_URL" "$NEIMO_DIR"
fi
git -C "$NEIMO_DIR" cat-file -e "$NEIMO_COMMIT^{commit}" 2> /dev/null ||
    git -C "$NEIMO_DIR" fetch --depth 1 origin "$NEIMO_COMMIT"
git -C "$NEIMO_DIR" checkout --quiet "$NEIMO_COMMIT"
# The submodules the ASR server builds from, at the commits the pinned one names:
# llama.cpp, which also provides ggml, and cpp-httplib for the HTTP server.
git -C "$NEIMO_DIR" submodule update --init --depth 1 llama.cpp third_party/cpp-httplib

# The patch, applied once: a forward check that passes applies it, one that
# fails only when a reverse check passes leaves it be, and anything else stops.
if git -C "$NEIMO_DIR" apply --check "$PATCH" 2> /dev/null; then
    git -C "$NEIMO_DIR" apply "$PATCH"
elif ! git -C "$NEIMO_DIR" apply --reverse --check "$PATCH" 2> /dev/null; then
    echo "asr/patches/nemo-speech-static-asr-lib.patch neither applies nor is applied" >&2
    exit 1
fi

# SentencePiece static, at the commit and with the options NeMo-Speech.cpp's
# own script uses, installed where the ASR library looks for it.
SPM_BUILD=$NEIMO_DIR/.deps/sentencepiece-build
SPM_PREFIX=$NEIMO_DIR/.deps/sentencepiece
if [[ ! -f $SPM_PREFIX/lib/libsentencepiece.a ]]; then
    SPM_SOURCE=$SPM_BUILD/source
    if [[ ! -d $SPM_SOURCE/.git ]]; then
        git clone --filter=blob:none --no-checkout "$SPM_URL" "$SPM_SOURCE"
    fi
    git -C "$SPM_SOURCE" fetch --depth 1 origin "$SPM_COMMIT"
    git -C "$SPM_SOURCE" checkout --quiet "$SPM_COMMIT"
    cmake -G Ninja -S "$SPM_SOURCE" -B "$SPM_BUILD/build" \
        ${toolchain_file[@]+"${toolchain_file[@]}"} \
        -DCMAKE_BUILD_TYPE=Release \
        -DSPM_BUILD_TEST=OFF \
        -DSPM_ENABLE_SHARED=OFF \
        -DSPM_ENABLE_TCMALLOC=OFF
    cmake --build "$SPM_BUILD/build" --target sentencepiece-static -j 4
    install -d "$SPM_PREFIX/lib" "$SPM_PREFIX/include"
    install -m 0644 "$SPM_BUILD/build/src/libsentencepiece.a" "$SPM_PREFIX/lib/libsentencepiece.a"
    install -m 0644 "$SPM_SOURCE/src/sentencepiece_processor.h" "$SPM_PREFIX/include/sentencepiece_processor.h"
fi

# nemo-speech with the ASR pipeline and the HTTP server, statically: the cpu-asr
# preset plus what the R1 needs of it. ggml is built for plain ARMv8-A, the
# Cortex-A53's, never for the building CPU: a native build on an Apple or other
# newer core would take dot product, int8 matrix and fp16 instructions the R1
# does not have. The static-link flags ride in on a fresh
# configure only, so a build directory that stands is configured as it is, and
# they are named on that configure whether or not a toolchain file is, since a
# native build on aarch64 Linux reads none; the
# -fopenmp in the standard libraries lands at the end of the link line, where
# the static libgomp's symbols resolve.
if [[ ! -f $NEIMO_DIR/build/cpu-asr/build.ninja ]]; then
    (
        cd "$NEIMO_DIR"
        cmake --preset cpu-asr \
            ${toolchain_file[@]+"${toolchain_file[@]}"} \
            -DNEMO_SPEECH_BUILD_HTTP=ON \
            -DNEMO_SPEECH_ASR_LIB_TYPE=STATIC \
            -DCMAKE_EXE_LINKER_FLAGS="-static -fopenmp" \
            -DGGML_NATIVE=OFF \
            -DGGML_CPU_ARM_ARCH=armv8-a \
            -DBUILD_SHARED_LIBS=OFF \
            -DCMAKE_C_STANDARD_LIBRARIES=-fopenmp \
            -DCMAKE_CXX_STANDARD_LIBRARIES=-fopenmp
    )
fi
cmake --build "$NEIMO_DIR/build/cpu-asr" -j "$JOBS"

# The artifact, and what it is: a static aarch64 executable, no interpreter,
# nothing to load at runtime.
install -d "$OUT"
install -m 0755 "$NEIMO_DIR/build/cpu-asr/bin/nemo-speech" "$OUT/nemo-speech"
if command -v file > /dev/null; then
    file "$OUT/nemo-speech"
fi
# The R1 has no dynamic loader: an executable whose program headers ask for one
# (PT_INTERP, type 3) is no artifact. Read with the host's Python, which every
# build host here has, as readelf is missing on a macOS host.
if python3 -c 'import struct,sys; d=open(sys.argv[1],"rb").read(); o,n=struct.unpack_from("<Q",d,32)[0],struct.unpack_from("<H",d,56)[0]; sys.exit(any(struct.unpack_from("<I",d,o+56*i)[0]==3 for i in range(n)))' "$OUT/nemo-speech"; then
    :
else
    echo "$OUT/nemo-speech asks for a dynamic loader; the R1 has none" >&2
    rm -f "$OUT/nemo-speech"
    exit 1
fi

# The model, fetched once and kept only whole and as pinned.
if [[ ! -f $OUT/$MODEL_NAME ]] || [[ $(sha256 "$OUT/$MODEL_NAME") != "$MODEL_SHA256" ]]; then
    echo "fetching $MODEL_NAME ($MODEL_BYTES bytes)"
    curl -fL -o "$OUT/$MODEL_NAME.part" "$MODEL_URL"
    size=$(stat -c %s "$OUT/$MODEL_NAME.part" 2> /dev/null || stat -f %z "$OUT/$MODEL_NAME.part")
    [[ $size == "$MODEL_BYTES" ]] || {
        echo "$MODEL_NAME is $size bytes, not the $MODEL_BYTES it is pinned to" >&2
        exit 1
    }
    [[ $(sha256 "$OUT/$MODEL_NAME.part") == "$MODEL_SHA256" ]] || {
        echo "$MODEL_NAME is not the model its SHA-256 names" >&2
        rm -f "$OUT/$MODEL_NAME.part"
        exit 1
    }
    mv "$OUT/$MODEL_NAME.part" "$OUT/$MODEL_NAME"
fi

(cd "$OUT" && sha256 nemo-speech > SHA256SUMS && sha256 "$MODEL_NAME" >> SHA256SUMS)
echo "built $OUT/nemo-speech and $OUT/$MODEL_NAME"