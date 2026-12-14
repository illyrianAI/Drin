#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
cd -- "$repo"

mode=debug
variant=dual
version_code=${DRIN_ANDROID_VERSION_CODE:-2}

while (( $# > 0 )); do
    case "$1" in
        --debug) mode=debug ;;
        --ci) mode=ci ;;
        --release) mode=release ;;
        dual|arm64-v8a|x86_64) variant=$1 ;;
        *)
            printf 'Usage: %s [--debug|--ci|--release] [dual|arm64-v8a|x86_64]\n' "$0" >&2
            exit 2
            ;;
    esac
    shift
done

case "$variant" in
    dual) abis=(arm64-v8a x86_64) ;;
    arm64-v8a|x86_64) abis=("$variant") ;;
esac

sdk=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}
: "${sdk:?Set ANDROID_SDK_ROOT or ANDROID_HOME to the Android SDK directory}"
ndk=${ANDROID_NDK_HOME:-"$sdk/ndk/28.2.13676358"}
build_tools_version=${ANDROID_BUILD_TOOLS_VERSION:-36.0.0}
build_tools="$sdk/build-tools/$build_tools_version"
android_jar="$sdk/platforms/android-35/android.jar"
case "$(uname -s)" in
    Linux) ndk_host=linux-x86_64 ;;
    Darwin) ndk_host=darwin-x86_64 ;;
    *) printf 'Build the APK from a Linux or macOS host.\n' >&2; exit 1 ;;
esac
ndk_bin="$ndk/toolchains/llvm/prebuilt/$ndk_host/bin"
for tool in "$build_tools"/{aapt2,d8,zipalign,apksigner} "$ndk_bin/llvm-strip"; do
    if [[ ! -x "$tool" ]]; then
        printf 'Missing Android build tool: %s\n' "$tool" >&2
        exit 1
    fi
done
if [[ ! -r "$android_jar" ]]; then
    printf 'Missing Android API 35 SDK platform: %s\n' "$android_jar" >&2
    exit 1
fi

out="$repo/target/android"
mkdir -p -- "$out"
stage=$(mktemp -d "$out/.staging.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT

for abi in "${abis[@]}"; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android; linker_var=CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER ;;
        x86_64) target=x86_64-linux-android; linker_var=CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER ;;
    esac
    linker="$ndk_bin/${target}24-clang"
    env "$linker_var=$linker" cargo build --locked --release -p drin-android --lib --target "$target" --target-dir "$repo/target"
    mkdir -p -- "$stage/lib/$abi"
    "$ndk_bin/llvm-strip" --strip-unneeded -o "$stage/lib/$abi/libdrin_android.so" \
        "$repo/target/$target/release/libdrin_android.so"
done

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\([^"]*\)"$/\1/p' Cargo.toml)
: "${version:?Workspace package version is missing}"
version_name=${DRIN_RELEASE_VERSION:-$version}
aapt2_link_flags=(
    --manifest packaging/android/AndroidManifest.xml
    --min-sdk-version 24
    --target-sdk-version 35
    --version-code "$version_code"
    --version-name "$version_name"
    -I "$android_jar"
    -o "$stage/unaligned.apk"
)
if [[ "$mode" == "debug" ]]; then
    aapt2_link_flags+=(--debug-mode)
fi
"$build_tools/aapt2" compile --dir packaging/android/res -o "$stage/resources.zip"
"$build_tools/aapt2" link "${aapt2_link_flags[@]}" "$stage/resources.zip"
mkdir -- "$stage/classes"
javac --release 17 -classpath "$android_jar" -d "$stage/classes" packaging/android/*.java
"$build_tools/d8" --min-api 24 --lib "$android_jar" --output "$stage" "$stage/classes/app/drin/editor/"*.class
(
    cd -- "$stage"
    zip -q unaligned.apk classes.dex
    zip -q -0 unaligned.apk lib/*/libdrin_android.so
)
"$build_tools/zipalign" -P 16 4 "$stage/unaligned.apk" "$stage/aligned.apk"

if [[ "$mode" == "release" ]]; then
    # Production release signing only: require explicit owner-managed keystore; never substitute debug keys.
    : "${DRIN_ANDROID_KEYSTORE:?Set DRIN_ANDROID_KEYSTORE to the production keystore file}"
    : "${DRIN_ANDROID_KEY_ALIAS:?Set DRIN_ANDROID_KEY_ALIAS to the production key alias}"
    : "${DRIN_ANDROID_STORE_PASS_FILE:?Set DRIN_ANDROID_STORE_PASS_FILE to a file containing the keystore password}"
    : "${DRIN_ANDROID_KEY_PASS_FILE:?Set DRIN_ANDROID_KEY_PASS_FILE to a file containing the key password}"
    if [[ ! -r "$DRIN_ANDROID_KEYSTORE" ]]; then
        printf 'Production keystore not readable: %s\n' "$DRIN_ANDROID_KEYSTORE" >&2
        exit 1
    fi
    "$build_tools/apksigner" sign \
        --ks "$DRIN_ANDROID_KEYSTORE" \
        --ks-key-alias "$DRIN_ANDROID_KEY_ALIAS" \
        --ks-pass "file:$DRIN_ANDROID_STORE_PASS_FILE" \
        --key-pass "file:$DRIN_ANDROID_KEY_PASS_FILE" \
        --v4-signing-enabled false \
        --out "$stage/Drin.apk" "$stage/aligned.apk"
    apk="$out/Drin-$version_name-$variant.apk"
else
    # CI tests a non-debuggable release build with a disposable key. Local debug builds reuse theirs.
    keystore="$out/debug.keystore"
    apk="$out/Drin-$variant-dev.apk"
    if [[ "$mode" == "ci" ]]; then
        keystore="$stage/ci.keystore"
        apk="$out/Drin-$variant-ci.apk"
    fi
    if [[ ! -f "$keystore" ]]; then
        (
            umask 077
            keytool -genkeypair -keystore "$stage/debug.keystore" -storetype PKCS12 \
                -storepass android -keypass android -alias androiddebugkey -dname "CN=Android Debug" \
                -keyalg RSA -keysize 2048 -validity 10000
            if ! ln -- "$stage/debug.keystore" "$keystore" && [[ ! -f "$keystore" ]]; then
                exit 1
            fi
        )
    fi
    "$build_tools/apksigner" sign --ks "$keystore" --ks-key-alias androiddebugkey --ks-pass pass:android \
        --key-pass pass:android --v4-signing-enabled false --out "$stage/Drin.apk" "$stage/aligned.apk"
fi
"$build_tools/apksigner" verify --verbose "$stage/Drin.apk"
"$build_tools/zipalign" -c -P 16 4 "$stage/Drin.apk"
mv -- "$stage/Drin.apk" "$apk"
if command -v sha256sum >/dev/null 2>&1; then
    (cd -- "$out" && sha256sum "$(basename -- "$apk")" > "$(basename -- "$apk").sha256")
elif command -v shasum >/dev/null 2>&1; then
    (cd -- "$out" && shasum -a 256 "$(basename -- "$apk")" > "$(basename -- "$apk").sha256")
fi
printf 'APK: %s\n' "$apk"
