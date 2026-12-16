#!/usr/bin/env bash
# Build the browser engine and generate its JS glue into web/src/wasm/pkg.
set -euo pipefail
cd "$(dirname "$0")/.."
# Panic locations name files: no one's home directory in the download.
export RUSTFLAGS="--remap-path-prefix=$(rustc --print sysroot)/lib/rustlib/src/rust=rust --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}/registry/src=cargo"
cargo build -p muara-wasm --target wasm32-unknown-unknown --profile wasm
wasm-bindgen --target web --remove-producers-section --out-dir web/src/wasm/pkg target/wasm32-unknown-unknown/wasm/muara_wasm.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz --converge --strip-target-features --strip-producers --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
    -o web/src/wasm/pkg/muara_wasm_bg.wasm web/src/wasm/pkg/muara_wasm_bg.wasm
fi
# Alert rules and price alerts, a module of their own loaded only when there is an alert. The crate is
# an rlib (the server links it natively), so the cdylib is asked for here. Ahead of the renaming below,
# which stops the script where it fails.
cargo rustc -p muara-rules-wasm --lib --crate-type cdylib --target wasm32-unknown-unknown --profile wasm
wasm-bindgen --target web --remove-producers-section --remove-name-section --out-dir web/src/wasm/rules --out-name rules target/wasm32-unknown-unknown/wasm/muara_rules_wasm.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz --converge --strip-target-features --strip-producers --strip-debug --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
    -o web/src/wasm/rules/rules_bg.wasm web/src/wasm/rules/rules_bg.wasm
fi
# wasm-bindgen names each import after a hash: some ninety names with sixteen random digits each,
# in the glue and again in the wasm, which hardly compress. Numbered in the glue's order instead,
# at the same length, both files are smaller and the same from one build to the next. Names not
# present in the glue (e.g. dead-function debug names left in the custom name section when
# wasm-opt is absent) stay unchanged; the check right after verifies every real wasm import
# exists in the glue.
perl -e '
  local $/;
  my ($js, $wasm) = @ARGV;
  my $name = qr/(__wb[A-Za-z0-9_]*_)([0-9a-f]{16})(?![0-9A-Za-z_])/;
  my (%to, $n);
  open my $f, "<", $js or die "$js: $!"; my $glue = <$f>; close $f;
  $glue =~ s/$name/$to{"$1$2"} \/\/= $1 . sprintf("%016x", ++$n)/ge;
  open $f, "<:raw", $wasm or die "$wasm: $!"; my $bin = <$f>; close $f;
  $bin =~ s/$name/$to{"$1$2"} \/\/ "$1$2"/ge;
  open $f, ">", $js or die; print $f $glue; close $f;
  open $f, ">:raw", $wasm or die; print $f $bin; close $f;
' web/src/wasm/pkg/muara_wasm.js web/src/wasm/pkg/muara_wasm_bg.wasm
if command -v node >/dev/null 2>&1; then
  node -e '
    const fs = require("fs");
    const glue = fs.readFileSync("web/src/wasm/pkg/muara_wasm.js", "utf8");
    const mod = new WebAssembly.Module(fs.readFileSync("web/src/wasm/pkg/muara_wasm_bg.wasm"));
    const missing = WebAssembly.Module.imports(mod)
      .filter(i => (i.module === "./muara_wasm_bg.js" || i.module === "wbg") && !glue.includes(i.name))
      .map(i => i.name);
    if (missing.length) {
      console.error("wasm imports missing from glue:", missing.join(", "));
      process.exit(1);
    }
  '
elif command -v deno >/dev/null 2>&1; then
  deno eval '
    const glue = Deno.readTextFileSync("web/src/wasm/pkg/muara_wasm.js");
    const mod = new WebAssembly.Module(Deno.readFileSync("web/src/wasm/pkg/muara_wasm_bg.wasm"));
    const missing = WebAssembly.Module.imports(mod)
      .filter(i => (i.module === "./muara_wasm_bg.js" || i.module === "wbg") && !glue.includes(i.name))
      .map(i => i.name);
    if (missing.length) {
      console.error("wasm imports missing from glue:", missing.join(", "));
      Deno.exit(1);
    }
  '
else
  echo "error: neither node nor deno found to verify wasm imports" >&2
  exit 1
fi
# Formulas, a module of their own loaded only when a chart has one: no glue, nothing imported.
cargo build -p muara-frost-script-wasm --target wasm32-unknown-unknown --profile wasm
mkdir -p web/src/wasm/frost-script
cp target/wasm32-unknown-unknown/wasm/muara_frost_script_wasm.wasm web/src/wasm/frost-script/frost-script.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz --converge --strip-target-features --strip-producers --strip-debug --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
    -o web/src/wasm/frost-script/frost-script.wasm web/src/wasm/frost-script/frost-script.wasm
fi
# A footprint's minutes read and folded, in the footprint worker: no glue, nothing imported.
cargo build -p muara-footprint-wasm --target wasm32-unknown-unknown --profile wasm
mkdir -p web/src/wasm/footprint
cp target/wasm32-unknown-unknown/wasm/muara_footprint_wasm.wasm web/src/wasm/footprint/footprint.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz --converge --strip-target-features --strip-producers --strip-debug --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
    -o web/src/wasm/footprint/footprint.wasm web/src/wasm/footprint/footprint.wasm
fi
# The order signer, a module of its own loaded only when someone trades: no glue, nothing imported.
cargo build -p muara-trade-wasm --target wasm32-unknown-unknown --profile wasm
mkdir -p web/src/wasm/trade
cp target/wasm32-unknown-unknown/wasm/muara_trade_wasm.wasm web/src/wasm/trade/trade.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz --converge --strip-target-features --strip-producers --strip-debug --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
    -o web/src/wasm/trade/trade.wasm web/src/wasm/trade/trade.wasm
fi
# Lighter's signer: Lighter's own library (Go) behind muara's narrow interface
# (signers/lighter), loaded only when a Lighter account trades. Go's loader comes
# from the same Go that built it, as it must.
if command -v go >/dev/null 2>&1; then
  mkdir -p web/src/wasm/lighter
  (cd signers/lighter && GOOS=js GOARCH=wasm go build -trimpath -ldflags="-s -w" -o ../../web/src/wasm/lighter/lighter.wasm .)
  GLUE="$(go env GOROOT)/lib/wasm/wasm_exec.js"
  [ -f "$GLUE" ] || GLUE="$(go env GOROOT)/misc/wasm/wasm_exec.js"
  cp "$GLUE" web/src/wasm/lighter/wasm_exec.js
else
  echo "skip lighter.wasm: go not found, keeping the existing web/src/wasm/lighter files" >&2
fi
for f in web/src/wasm/pkg/muara_wasm_bg.wasm web/src/wasm/pkg/muara_wasm.js web/src/wasm/rules/rules_bg.wasm web/src/wasm/rules/rules.js web/src/wasm/frost-script/frost-script.wasm web/src/wasm/footprint/footprint.wasm web/src/wasm/trade/trade.wasm web/src/wasm/lighter/lighter.wasm; do
  [ -f "$f" ] || continue
  printf '%-45s %8d bytes  %7d gzip\n' "$f" "$(wc -c <"$f")" "$(gzip -9c "$f" | wc -c)"
done
