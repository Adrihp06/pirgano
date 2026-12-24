set -e
cd ~/.cache/pirgano-blood; mkdir -p dlllvm llvm
curl -sSL -o dlllvm/l.zst https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.8/LLVM-23.1.8-Linux-X64.tar.zst
echo "d14d3b1a4aa77813d489e79ea27c9dd8f9d560f6be416ece307dffaf8e3a4c0b  dlllvm/l.zst" | sha256sum -c
zstd -dc --long=30 dlllvm/l.zst | tar x -C llvm --strip-components=1 --wildcards '*/bin/clang' '*/bin/clang-23' '*/bin/clang++' '*/bin/lld' '*/bin/ld.lld' '*/bin/llvm-ar' '*/bin/llvm-nm' '*/bin/llvm-objcopy' '*/bin/llvm-strip' '*/lib/clang/23/*' '*/lib/libclang.so*' && rm -r dlllvm
llvm/bin/clang --version; du -sh llvm
