"""The .proto files the SDK is generated from, and the generated modules moved under virtax._proto.

protos.py ROOT...          prints the control API's .proto files and every file they import, as protoc names them
protos.py --rewrite DIR    makes the generated modules in DIR import one another under virtax._proto
"""

import os
import re
import sys

IMPORT = re.compile(r'^import\s+(?:public\s+)?"([^"]+)";', re.M)


def closure(roots: list[str]) -> list[str]:
    def found(name: str) -> str | None:
        for root in roots:
            path = os.path.join(root, name)
            if os.path.isfile(path):
                return path
        return None

    control = os.path.join(roots[0], "virtax", "control")
    wanted = [f"virtax/control/{name}" for name in sorted(os.listdir(control)) if name.endswith(".proto")]
    wanted.append("virtax/not_given.proto")
    seen: set[str] = set()
    while wanted:
        name = wanted.pop()
        if name in seen or name.startswith("google/protobuf/"):
            continue
        path = found(name)
        if path is None:
            raise SystemExit(f"protos.py: {name} is in none of {' '.join(roots)}")
        seen.add(name)
        with open(path, encoding="utf-8") as f:
            wanted.extend(IMPORT.findall(f.read()))
    return sorted(seen)


def rewrite(out: str) -> None:
    for directory, _, names in os.walk(out):
        for name in names:
            if not name.endswith((".py", ".pyi")):
                continue
            path = os.path.join(directory, name)
            with open(path, encoding="utf-8") as f:
                text = f.read()
            text = re.sub(r"^from virtax\.", "from virtax._proto.virtax.", text, flags=re.M)
            text = re.sub(r"^from virtax import ", "from virtax._proto.virtax import ", text, flags=re.M)
            text = re.sub(r"^import virtax\.", "import virtax._proto.virtax.", text, flags=re.M)
            with open(path, "w", encoding="utf-8") as f:
                f.write(text)
    for directory, _, _ in os.walk(out):
        init = os.path.join(directory, "__init__.py")
        if not os.path.exists(init):
            open(init, "w").close()


def main() -> None:
    if sys.argv[1:2] == ["--rewrite"]:
        rewrite(sys.argv[2])
    else:
        print(" ".join(closure(sys.argv[1:])))


if __name__ == "__main__":
    main()
