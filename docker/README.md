# Docker クロスビルド手順

Linux ホスト上の Docker から、Linux（musl 静的リンク）・Windows（MSVC 静的 CRT）・macOS 向けの単独配布バイナリを生成できます。

成果物の取り出しは、snap 版 Docker を含む全環境で動作する `docker create` + `docker cp` 方式を使います。

## Linux（musl 静的リンク）

### x86_64-unknown-linux-musl

```bash
docker build -f docker/Dockerfile.linux-musl --target artifact -t bsg-linux-x86_64 .
cid=$(docker create bsg-linux-x86_64)
docker cp "$cid:/bridge-shellgate" ./bridge-shellgate-linux-x86_64
docker rm "$cid"
```

### aarch64-unknown-linux-musl

```bash
docker build -f docker/Dockerfile.linux-musl.aarch64 --target artifact -t bsg-linux-aarch64 .
cid=$(docker create bsg-linux-aarch64)
docker cp "$cid:/bridge-shellgate" ./bridge-shellgate-linux-aarch64
docker rm "$cid"
```

## Windows（MSVC + `+crt-static`）

### x86_64-pc-windows-msvc

```bash
docker build -f docker/Dockerfile.windows --build-arg RUST_TARGET=x86_64-pc-windows-msvc --target artifact -t bsg-windows-x86_64 .
cid=$(docker create bsg-windows-x86_64)
docker cp "$cid:/bridge-shellgate.exe" ./bridge-shellgate-windows-x86_64.exe
docker rm "$cid"
```

### aarch64-pc-windows-msvc

```bash
docker build -f docker/Dockerfile.windows --build-arg RUST_TARGET=aarch64-pc-windows-msvc --target artifact -t bsg-windows-aarch64 .
cid=$(docker create bsg-windows-aarch64)
docker cp "$cid:/bridge-shellgate.exe" ./bridge-shellgate-windows-aarch64.exe
docker rm "$cid"
```

## macOS（Darwin）

### universal2-apple-darwin（Apple Silicon / Intel 両対応）

```bash
docker build -f docker/Dockerfile.macos --build-arg RUST_TARGET=universal2-apple-darwin --target artifact -t bsg-macos-universal2 .
cid=$(docker create bsg-macos-universal2)
docker cp "$cid:/bridge-shellgate" ./bridge-shellgate-macos-universal2
docker rm "$cid"
```

単一アーキテクチャだけ生成する場合は `--build-arg RUST_TARGET=aarch64-apple-darwin` または `--build-arg RUST_TARGET=x86_64-apple-darwin` を指定します。
