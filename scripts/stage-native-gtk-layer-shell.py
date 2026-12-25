#!/usr/bin/env python3
"""Stage narrowly scoped native compositor output management in private GTK library.
Upstream: gtk4-layer-shell v1.1.1 / 4867d7b85cdf1e829fc1fd6f1d5f04c42cc99389.
The upstream monitor-list callback remaps automatic layer windows. Under an
authenticated Melania Native display controller, output membership and layer
reflow are authoritatively managed by the compositor instead. Do not copy
this private modified library into the system runtime or enable it for Labwc.
"""
import argparse
import pathlib
import re
import subprocess

COMMIT="4867d7b85cdf1e829fc1fd6f1d5f04c42cc99389"
ANCHOR=re.compile(r"(?m)^static void monitors_changed\s*\([^{}]*\)\s*\{")
GUARD=r"""
    /* Melania's native output controller explicitly rebinds automatic
       shell roles before the new output state is published. Do not
       destroy those live Wayland roles on a GDK monitor-list event.
       Other compositors keep the upstream remap behavior. */
    if (g_strcmp0(g_getenv("MELANIA_NATIVE_LAYER_OUTPUTS_MANAGED"), "1") == 0 &&
        g_strcmp0(g_getenv("XDG_CURRENT_DESKTOP"), "Melania-Native") == 0 &&
        g_getenv("MELANIA_DISPLAY_PREVIEW_SOCKET") != NULL) {
        g_message("MELANIA_NATIVE_LAYER_MONITOR_CHANGE_DELEGATED=true");
        return;
    }
"""

def apply(text):
    if "MELANIA_NATIVE_LAYER_OUTPUTS_MANAGED" in text:
        raise ValueError("private layer compatibility guard is already present")
    matches=list(ANCHOR.finditer(text))
    if len(matches)!=1:
        raise ValueError("upstream monitor-change callback does not match pinned profile")
    offset=matches[0].end()
    return text[:offset]+GUARD+text[offset:]

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source",type=pathlib.Path,required=True)
    args=parser.parse_args()
    root=args.source.resolve(strict=True)
    if subprocess.check_output(["git","-C",str(root),"rev-parse","HEAD"],text=True).strip()!=COMMIT:
        raise SystemExit("unexpected GTK layer-shell checkout")
    if subprocess.check_output(["git","-C",str(root),"status","--porcelain"],text=True).strip():
        raise SystemExit("expected clean temporary upstream checkout")
    path=root/"src"/"gtk4-layer-shell.c"
    if path.is_symlink() or not path.is_file() or path.resolve().parent!=root/"src":
        raise SystemExit("unexpected GTK layer-shell source")
    path.write_text(apply(path.read_text()))
    print("MELANIA_NATIVE_PRIVATE_LAYER_COMPATIBILITY_STAGED=true")

if __name__=="__main__":
    main()
