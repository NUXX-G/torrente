# cc wrapper for cross-checking macOS targets with zig (pip install ziglang): drops the
# target flags cc-rs adds and passes `-target <arch>-macos` to `zig cc`.
import subprocess, sys
target, args = sys.argv[1], sys.argv[2:]
out, skip = [], False
for a in args:
    if skip:
        skip = False
        continue
    if a.startswith("--target=") or a.startswith("-mmacosx-version-min"):
        continue
    if a in ("-target", "-arch"):
        skip = True
        continue
    out.append(a)
sys.exit(subprocess.call([sys.executable, "-m", "ziglang", "cc", "-target", target] + out))
