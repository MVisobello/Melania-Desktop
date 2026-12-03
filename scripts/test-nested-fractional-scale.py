#!/usr/bin/env python3
"""Exercise real fractional-scale negotiation in isolated nested sessions."""
import os
import pathlib
import subprocess
import tempfile
import time

ROOT=pathlib.Path(__file__).resolve().parents[1]
def main():
    binary=pathlib.Path(os.environ.get("MELANIA_COMPOSITOR",ROOT/"target/debug/melania-compositor")).resolve()
    protocols=pathlib.Path(subprocess.check_output(
        ["pkg-config","--variable=pkgdatadir","wayland-protocols"],text=True).strip())
    with tempfile.TemporaryDirectory(prefix="melania-scale-proof-") as directory:
        base=pathlib.Path(directory)
        generated=[]
        for name,relative in [
            ("fractional-scale-v1","staging/fractional-scale/fractional-scale-v1.xml"),
            ("viewporter","stable/viewporter/viewporter.xml"),
            ("xdg-shell","stable/xdg-shell/xdg-shell.xml"),
        ]:
            xml=protocols/relative
            header=base/(name+"-client-protocol.h")
            code=base/(name+"-protocol.c")
            subprocess.run(["wayland-scanner","client-header",str(xml),str(header)],check=True)
            subprocess.run(["wayland-scanner","private-code",str(xml),str(code)],check=True)
            generated.append(str(code))
        client=base/"proof"
        flags=subprocess.check_output(["pkg-config","--cflags","--libs","wayland-client"],text=True).split()
        subprocess.run(["cc","-std=c11","-Wall","-Wextra","-I",str(base),
            str(ROOT/"tests/clients/fractional-scale-proof.c"),*generated,*flags,
            "-o",str(client)],check=True)
        for units in (150,180,240):
            runtime=base/str(units)
            runtime.mkdir(mode=0o700)
            log=runtime/"compositor.log"
            env=os.environ.copy()
            env.update(XDG_RUNTIME_DIR=str(runtime),MELANIA_NESTED_SCALE_120=str(units),
                       MELANIA_NESTED_XWAYLAND="0",MELANIA_DEBUG_RENDER="1",
                       WINIT_UNIX_BACKEND="x11",LIBGL_ALWAYS_SOFTWARE="1")
            env.pop("WAYLAND_DISPLAY",None)
            with log.open("w") as stream:
                server=subprocess.Popen([str(binary)],env=env,stdout=stream,stderr=subprocess.STDOUT)
                try:
                    deadline=time.monotonic()+20
                    socket=None
                    while time.monotonic()<deadline and server.poll() is None:
                        socket=next((p for p in runtime.glob("melania-*") if p.is_socket()
                                     and p.name.removeprefix("melania-").isdigit()),None)
                        if socket: break
                        time.sleep(.1)
                    if socket is None: raise RuntimeError("private Wayland socket unavailable")
                    client_env=env.copy()
                    client_env["WAYLAND_DISPLAY"]=socket.name
                    result=subprocess.run([str(client),str(units)],env=client_env,
                                          check=True,timeout=20,capture_output=True,text=True)
                    print(result.stdout.strip())
                    assert f"scale={units} " in result.stdout
                    assert server.poll() is None
                    assert f"MELANIA_NESTED_OUTPUT_SCALE_120={units}" in log.read_text()
                    assert f"MELANIA_NESTED_SCALED_WINDOW_SUBMITTED scale={units}" in log.read_text(), "No actual scaled window swap"
                finally:
                    if server.poll() is None:
                        server.terminate()
                        try: server.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            server.kill()
                            server.wait(timeout=5)
                    print(log.read_text(errors="replace"))

if __name__=="__main__":
    main()
