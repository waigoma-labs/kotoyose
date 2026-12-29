"""Validate a native child payload without adding runtime dependencies."""
from pathlib import Path
import sys
import tomllib


def main(stage: Path, *, linux: bool = False) -> None:
    root = Path(__file__).resolve().parents[2]
    version = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    names = ["kotoyose-child-app"] if linux else [
        # Setup extracts the programs of the chosen role.
        "kotoyose-child-app.exe", "kotoyose-child-background.exe", "kotoyose-host.exe", "kotoyose-server.exe",
        # Optional component (Desktop app). The installer extracts them only when it is selected.
        "kotoyose-desktop.exe", "kotoyose-desktop-launcher.exe", "WebView2Loader.dll",
    ]
    for name in names:
        if not (stage / "bin" / name).is_file():
            raise SystemExit(f"Missing native binary: {name}")
    if not linux:
        # Setup extracts these outside bin\: the close helper, and the license text WebView2Loader.dll needs.
        for name in ["stop-child.exe", "licenses/WebView2-SDK-LICENSE.txt"]:
            if not (stage / name).is_file():
                raise SystemExit(f"Missing installer file: {name}")
    print(f"Native child payload validated: {version}")


if __name__ == "__main__":
    main(Path(sys.argv[1]), linux=sys.argv[2:] == ["--linux"])
