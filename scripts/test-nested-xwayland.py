#!/usr/bin/env python3
"""Real nested rootless XWayland integration test, run under a private Xvfb.

Use the compositor's own announced X11 display, never the outer X server.
No mocked windows or fabricated IPC rows. Fail on missing map, real client
commit, focus, minimization, reactivation or close. Requires xterm/XWayland.
"""
import os
import pathlib
import re
import socket
import subprocess
import tempfile
import time

ROOT=pathlib.Path(__file__).resolve().parents[1]
TITLE="Melania XWayland smoke"
def until(predicate, description, timeout=30):
    end=time.monotonic()+timeout
    while time.monotonic()<end:
        result=predicate()
        if result:
            return result
        time.sleep(0.1)
    raise RuntimeError("Timed out: "+description)

def request(path, command):
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(3)
        sock.connect(str(path))
        sock.sendall((command+"\n").encode())
        sock.shutdown(socket.SHUT_WR)
        chunks=[]
        while True:
            chunk=sock.recv(4096)
            if not chunk:
                break
            chunks.append(chunk)
        return b"".join(chunks).decode()

def windows(path):
    return [line.split("\t") for line in request(path,"LIST").splitlines()
            if line.startswith("WINDOW\t")]

def stop(process):
    if process is not None and process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)

def main():
    binary=pathlib.Path(os.environ.get("MELANIA_COMPOSITOR",ROOT/"target/debug/melania-compositor"))
    with tempfile.TemporaryDirectory(prefix="melania-xwayland-") as directory:
        runtime=pathlib.Path(directory)
        runtime.chmod(0o700)
        log=runtime/"compositor.log"
        env=os.environ.copy()
        env.update(XDG_RUNTIME_DIR=directory,MELANIA_NESTED_XWAYLAND="1",
                   MELANIA_DEBUG_RENDER="1",WINIT_UNIX_BACKEND="x11",
                   LIBGL_ALWAYS_SOFTWARE="1")
        env.pop("WAYLAND_DISPLAY",None)
        client=None
        with log.open("w") as stream:
            compositor=subprocess.Popen([str(binary)],env=env,stdout=stream,
                                        stderr=subprocess.STDOUT)
            def logs():
                if compositor.poll() is not None:
                    raise RuntimeError("Compositor terminated unexpectedly")
                return log.read_text(errors="replace")
            try:
                match=until(lambda:re.search(r"MELANIA_XWAYLAND_READY DISPLAY=:(\d+)",logs()),
                            "private XWayland server")
                display=":"+match.group(1)
                if display==env.get("DISPLAY"):
                    raise RuntimeError("Refusing to test on the outer X11 display")
                control=until(lambda:next(iter(runtime.glob("melania-*-control.sock")),None),
                              "private control socket")
                client_env=env.copy()
                client_env["DISPLAY"]=display
                client=subprocess.Popen(["xterm","-title",TITLE,"-geometry","32x8"],
                                        env=client_env)
                # X11 WM_NAME can be populated after MapNotify; WM_CLASS
                # is a separate identity. Only xterm is launched here.
                # Decode the actual escaped IPC metadata, never fabricate it.
                from urllib.parse import unquote
                def find_xterm():
                    rows=windows(control)
                    return next((row for row in rows if len(row)==6 and
                        (unquote(row[4])==TITLE or unquote(row[5]).lower()=="xterm")),None)
                try:
                    row=until(find_xterm,"mapped xterm in compositor IPC")
                except RuntimeError:
                    print("X11 IPC snapshot:",repr(windows(control)))
                    raise
                identity=row[1]
                def window():
                    return next((row for row in windows(control)
                                 if row[1]==identity),None)
                until(lambda:"MELANIA_WL_COMMIT toplevel" in logs(),
                      "actual associated X11 Wayland surface commit")
                request(control,"ACTIVATE "+identity)
                until(lambda:window() and window()[2]=="1","focus")
                request(control,"MINIMIZE "+identity)
                until(lambda:window() and window()[3]=="1","minimize")
                request(control,"ACTIVATE "+identity)
                until(lambda:window() and window()[2:4]==["1","0"],"restore")
                request(control,"CLOSE "+identity)
                until(lambda:not window(),"close removes X11 window")
                until(lambda:client.poll() is not None,"xterm exits")
                request(control,"QUIT")
                if compositor.wait(timeout=10)!=0:
                    raise RuntimeError("Unclean compositor shutdown")
                print("MELANIA_XWAYLAND_REAL_XTERM_PASS=true")
            finally:
                stop(client)
                stop(compositor)
                print(log.read_text(errors="replace"))

if __name__=="__main__":
    main()
