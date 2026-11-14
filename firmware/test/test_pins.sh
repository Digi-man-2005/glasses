#!/bin/sh
# The pin guard must accept the shipped defaults and refuse every reserved/duplicate/invalid pin.
cd "$(dirname "$0")/.." || exit 2
CC=${CC:-cc}
base="$CC -std=c11 -fsyntax-only -Imain test/pins_check.c"
fail=0
ok()  { if $base "$@" >/dev/null 2>&1; then :; else echo "FAIL (should compile): $*"; fail=1; fi; }
bad() { if $base "$@" >/dev/null 2>&1; then echo "FAIL (should be refused): $*"; fail=1; fi; }
n=0
ok;                                                n=$((n+1))
ok -DGL_MODULE_VARIANT=1 -DGL_BOARD_REV=1;         n=$((n+1))
ok -DGL_MODULE_VARIANT=2 -DGL_BOARD_REV=2;         n=$((n+1))
PINS="GL_BUTTON_GPIO GL_BNO_SCK_GPIO GL_BNO_MOSI_GPIO GL_BNO_MISO_GPIO GL_BNO_CS_GPIO GL_BNO_INT_GPIO GL_BNO_RST_GPIO GL_BNO_WAKE_GPIO"
for p in $PINS; do
  for g in 0 3 19 20 26 27 28 29 30 31 32 33 34 35 36 37 38 43 44 45 46 48 49 -1; do
    bad -D$p=$g; n=$((n+1))
  done
done
# the module/revision decides some pins
bad -DGL_BUTTON_GPIO=33 -DGL_MODULE_VARIANT=2;       n=$((n+1))
ok  -DGL_BUTTON_GPIO=33 -DGL_MODULE_VARIANT=1;       n=$((n+1))
bad -DGL_BUTTON_GPIO=48 -DGL_BOARD_REV=1;            n=$((n+1))
ok  -DGL_BUTTON_GPIO=48 -DGL_BOARD_REV=2 -DGL_MODULE_VARIANT=1; n=$((n+1))
bad -DGL_BUTTON_GPIO=38 -DGL_BOARD_REV=2;            n=$((n+1))
ok  -DGL_BUTTON_GPIO=38 -DGL_BOARD_REV=1 -DGL_MODULE_VARIANT=1; n=$((n+1))
# duplicates
bad -DGL_BNO_CS_GPIO=14;                             n=$((n+1))
bad -DGL_BUTTON_GPIO=21;                             n=$((n+1))
echo "pin guard: $n cases, $([ $fail = 0 ] && echo 0 failures || echo FAILURES)"
exit $fail
