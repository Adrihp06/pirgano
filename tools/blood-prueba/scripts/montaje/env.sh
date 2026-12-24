# source this: entorno aislado para Blood 0.0.22
export W=$HOME/.cache/pirgano-blood
[ -n "${REAL_HOME:-}" ] || export REAL_HOME=$HOME
export W=$REAL_HOME/.cache/pirgano-blood
export BLOOD_CC=$W/llvm/bin/clang LIBCLANG_PATH=$W/llvm/lib
export PATH=$W/blood:$W/llvm/bin:$W/py/bin:$PATH
export BLOOD_TOOLCHAIN_AUTO=0
