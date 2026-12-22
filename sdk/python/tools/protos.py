"""The .proto files the SDK is generated from, and the generated modules moved under virtax._proto.

    protos.py --copy INTO ROOT...  copies the control API's .proto files and every file they import into INTO, and
                                   prints them as protoc names them
    protos.py --rewrite DIR        makes the generated modules in DIR import one another under virtax._proto

A service may name a message the same as one of its methods (Totals returns Totals): protoc then takes the name for
the method, where the other compilers take it for the message. The copy names such a message in full, as protoc
writes every name into what it generates anyway, so that what is generated is the same.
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


SERVICE = re.compile(r"service\s+\w+\s*\{.*?\n\}", re.S)
RPC = re.compile(r"(rpc\s+\w+\s*\(\s*(?:stream\s+)?)([\w.]+)(\s*\)\s*returns\s*\(\s*(?:stream\s+)?)([\w.]+)(\s*\))")
PACKAGE = re.compile(r"^package\s+([\w.]+);", re.M)


def qualified(text: str) -> str:
    package = PACKAGE.search(text)
    if package is None:
        return text

    def service(found: re.Match[str]) -> str:
        block = found.group(0)
        methods = set(re.findall(r"rpc\s+(\w+)", block))

        def named(name: str) -> str:
            return f".{package.group(1)}.{name}" if name in methods else name

        return RPC.sub(lambda m: m.group(1) + named(m.group(2)) + m.group(3) + named(m.group(4)) + m.group(5), block)

    return SERVICE.sub(service, text)


def copy(into: str, roots: list[str]) -> list[str]:
    names = closure(roots)
    for name in names:
        for root in roots:
            path = os.path.join(root, name)
            if os.path.isfile(path):
                break
        with open(path, encoding="utf-8") as f:
            text = qualified(f.read())
        os.makedirs(os.path.dirname(os.path.join(into, name)), exist_ok=True)
        with open(os.path.join(into, name), "w", encoding="utf-8") as f:
            f.write(text)
    return names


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
    elif sys.argv[1:2] == ["--copy"]:
        print(" ".join(copy(sys.argv[2], sys.argv[3:])))
    else:
        print(" ".join(closure(sys.argv[1:])))


if __name__ == "__main__":
    main()
