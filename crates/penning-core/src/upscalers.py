"""Sets up upscalers with Proton's own code, then runs the arguments.

Proton does this itself only when it starts a program with the verb
"waitforexitandrun", which waits until nothing else runs in the prefix. That
would never happen in a chamber with a session.
"""

import fcntl
import os
import sys
import traceback
import types

# Same as in Proton's own "proton" script.
SETTINGS = {
    "PROTON_FSR3_UPGRADE": "fsr3",
    "PROTON_FSR4_UPGRADE": "fsr4",
    "PROTON_DLSS_UPGRADE": "dlss",
    "PROTON_XESS_UPGRADE": "xess",
    "PROTON_STREAMLINE_UPGRADE": "streamline",
    "PROTON_USE_OPTISCALER": "optiscaler",
}


def set_up():
    # Importing the package itself would run its game fixes.
    package = types.ModuleType("protonfixes")
    package.__path__ = [os.path.join(os.environ["PROTONPATH"], "protonfixes")]
    sys.modules["protonfixes"] = package
    from protonfixes import upscalers

    wanted = {name for key, name in SETTINGS.items() if os.environ.get(key, "0") not in ("", "0")}
    if os.environ.get("PROTON_MLFG_UPGRADE", "1") not in ("", "0"):
        wanted.add("mlfg")
    data = os.environ["WINEPREFIX"]
    env = dict(os.environ)
    # Programs that start at the same time would write the same files.
    with open("/tmp/.penning-upscalers", "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        upscalers.setup_upscalers(wanted, env, data, os.path.join(data, "pfx"))
    os.environ.update(env)


try:
    set_up()
except Exception:
    # Not fatal, the game runs without them.
    traceback.print_exc()
os.execv(sys.argv[1], sys.argv[1:])
