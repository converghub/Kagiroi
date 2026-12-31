"""Bounded pure Python subset for offline candidate checks.

All modules are parsed before the first case. Calls can only reach local
definitions or fixed primitives. No guest or host module loading, arbitrary
attribute lookup, or dynamic execution. Every case gets a fresh budget.
"""
import ast
import json
import math
import operator
import re


def _ordered_sum(items, start=0):
    # Use the same left-to-right numeric sum on the guest and newer hosts.
    _need(type(start) in (bool, int, float))
    for x in items:
        _need(type(x) in (bool, int, float))
        start += x
        _size(start)
    return start


_BINARY = {ast.Add: operator.add, ast.Sub: operator.sub, ast.Mult: operator.mul,
           ast.Div: operator.truediv, ast.FloorDiv: operator.floordiv, ast.Mod: operator.mod}
_UNARY = {ast.UAdd: operator.pos, ast.USub: operator.neg, ast.Not: operator.not_}
_COMPARE = {ast.Lt: operator.lt, ast.LtE: operator.le, ast.Gt: operator.gt,
            ast.GtE: operator.ge, ast.Eq: operator.eq, ast.NotEq: operator.ne,
            ast.In: lambda x, y: x in y, ast.NotIn: lambda x, y: x not in y}
_BUILTINS = {"abs": abs, "min": min, "max": max, "len": len, "sum": _ordered_sum,
             "round": round, "sorted": sorted, "range": range, "list": list,
             "int": int, "float": float, "bool": bool, "str": str, "all": all, "any": any}
_METHODS = {"strip": str.strip, "lstrip": str.lstrip, "rstrip": str.rstrip,
            "split": str.split, "join": str.join, "lower": str.lower, "upper": str.upper,
            "startswith": str.startswith, "endswith": str.endswith, "replace": str.replace,
            "zfill": str.zfill, "isdigit": str.isdigit, "isalpha": str.isalpha, "find": str.find, "count": str.count}
_NODES = {ast.Return, ast.Assign, ast.AugAssign, ast.If, ast.For, ast.Expr,
          ast.Call, ast.Name, ast.Constant, ast.BinOp, ast.UnaryOp, ast.BoolOp, ast.IfExp,
          ast.And, ast.Or, ast.Compare, ast.Subscript, ast.Slice, ast.List, ast.Attribute,
          ast.JoinedStr, ast.FormattedValue, ast.Load, ast.Store, *_BINARY, *_UNARY, *_COMPARE}
_FILE = re.compile(r"[a-z_][a-z_0-9]{0,62}\.py")
_NAME = re.compile(r"[a-zA-Z_][a-zA-Z_0-9]{0,62}")


class _Refused(Exception):
    pass


def _need(allowed, reason="unsupported"):
    if not allowed:
        raise _Refused(reason)


def _size(x, depth=0):
    """Limit intermediate values as well as cases, including repeated sublists."""
    _need(depth <= 8, "value_limit")
    if type(x) is list:
        _need(len(x) <= 256, "value_limit")
        size = 1
        for item in x:
            size += _size(item, depth + 1)
            _need(size <= 2048, "value_limit")
        return size
    if type(x) is str:
        _need(len(x) <= 1024 and len(x.encode()) <= 2048, "value_limit")
        return 1 + len(x)
    if type(x) is int:
        _need(x.bit_length() <= 192, "value_limit")
    elif type(x) is float:
        _need(math.isfinite(x), "value_limit")
    else:
        _need(x is None or type(x) is bool, "bad_value")
    return 1


def same(x, y):
    if type(x) is not type(y):
        return False
    if type(x) is list:
        return len(x) == len(y) and all(same(a, b) for a, b in zip(x, y))
    return x == y


def _doc(node):
    return (isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant)
            and type(node.value.value) is str)


def _annotation(node):
    return (node is None
            or (isinstance(node, ast.Name) and node.id in ("str", "int", "bool", "float", "list"))
            or (isinstance(node, ast.Constant) and node.value is None)
            or (isinstance(node, ast.Subscript) and isinstance(node.value, ast.Name)
                and node.value.id == "list" and _annotation(node.slice)))


def _validate(fn, available):
    args = fn.args
    _need(not (fn.decorator_list or getattr(fn, "type_params", ()) or args.defaults
               or args.kwonlyargs or args.vararg or args.kwarg or args.posonlyargs))
    names = {a.arg for a in args.args}
    _need(len(names) == len(args.args) <= 8 and _annotation(fn.returns)
          and all(_NAME.fullmatch(a.arg) and _annotation(a.annotation) for a in args.args))
    nodes = [n for stmt in fn.body for n in ast.walk(stmt)]
    for n in nodes:
        _need(type(n) in _NODES)
        if isinstance(n, ast.Name) and isinstance(n.ctx, ast.Store):
            names.add(n.id)
    _need(not names.intersection(available))
    methods = set()
    for n in nodes:
        if isinstance(n, ast.Call):
            _need(not n.keywords and len(n.args) <= 8)
            if isinstance(n.func, ast.Attribute):
                _need(n.func.attr in _METHODS)
                methods.add(n.func)
            else:
                _need(isinstance(n.func, ast.Name) and n.func.id in available, "unknown_function")
        elif isinstance(n, ast.Attribute):
            _need(n in methods)
        elif isinstance(n, ast.Name):
            _need(_NAME.fullmatch(n.id) and (n.id in names or n.id in available), "unknown_name")
        elif isinstance(n, ast.Assign):
            _need(len(n.targets) == 1 and isinstance(n.targets[0], ast.Name))
        elif isinstance(n, (ast.For, ast.AugAssign)):
            _need(isinstance(n.target, ast.Name))
        elif isinstance(n, ast.Expr):
            _need(_doc(n))
        elif isinstance(n, ast.FormattedValue):
            _need(n.conversion == -1)
            if n.format_spec is not None:
                parts = n.format_spec.values
                _need(len(parts) == 1 and isinstance(parts[0], ast.Constant)
                      and re.fullmatch(r"0?[1-9]?[0-9]?d", parts[0].value))
        elif isinstance(n, ast.Constant):
            _size(n.value)


def _load(files):
    _need(type(files) is dict and 1 <= len(files) <= 8, "bad_files")
    modules, edges = {}, {}
    for path, source in files.items():
        _need(type(path) is str and _FILE.fullmatch(path) and type(source) is str, "bad_files")
        _need(path not in ("test.py", "tests.py") and not path.startswith("test_")
              and not path.endswith(("_test.py", "_tests.py")), "bad_files")
        _need(0 < len(source) <= 8192 and len(source.encode()) <= 8192, "source_limit")
        tree = ast.parse(source, feature_version=(3, 11))
        _need(sum(1 for _ in ast.walk(tree)) <= 1024, "source_limit")
        functions, imports = {}, set()
        for n in tree.body:
            if _doc(n):
                continue
            if isinstance(n, ast.ImportFrom):
                _need(n.level == 0 and n.module and n.module + ".py" in files, "unknown_module")
                dep = n.module + ".py"
                imports.add(dep)
                for item in n.names:
                    _need(item.asname is None and item.name not in functions and _NAME.fullmatch(item.name))
                    functions[item.name] = (dep, None)
            else:
                _need(isinstance(n, ast.FunctionDef) and _NAME.fullmatch(n.name)
                      and not n.name.startswith("test_") and n.name not in functions)
                functions[n.name] = (path, n)
        _need(functions and not functions.keys() & _BUILTINS.keys())
        modules[path], edges[path] = functions, imports
    # Resolve only definitions in the supplied set. Reject cycles and re-exports.
    while edges:
        leaves = {p for p, deps in edges.items() if not deps}
        _need(leaves, "import_cycle")
        edges = {p: deps - leaves for p, deps in edges.items() if p not in leaves}
    for functions in modules.values():
        for name, (path, fn) in functions.items():
            if fn is None:
                _need(name in modules[path] and modules[path][name][0] == path
                      and modules[path][name][1] is not None, "unknown_function")
                functions[name] = modules[path][name]
            else:
                _validate(fn, functions.keys() | _BUILTINS.keys())
    return modules


def _binary(op, x, y):
    if type(op) is ast.Mod:
        _need(type(x) in (int, float, bool))  # No format strings.
    if type(op) is ast.Mult and (type(x) in (list, str) or type(y) in (list, str)):
        seq, count = (x, y) if type(x) in (list, str) else (y, x)
        _need(type(count) is int and 0 <= count <= 1024
              and len(seq) * count <= (256 if type(seq) is list else 1024), "value_limit")
    return _BINARY[type(op)](x, y)


def _text_call(text, method, args):
    # Check expansion before allocating the result. The normal value check
    # still applies afterwards, including the encoded byte limit.
    if method == "zfill":
        _need(len(args) == 1 and type(args[0]) is int and args[0] <= 1024, "value_limit")
    elif method == "join":
        _need(len(args) == 1 and type(args[0]) in (list, str))
        parts = args[0]
        _need(all(type(part) is str for part in parts))
        _need(sum(map(len, parts)) + len(text) * max(0, len(parts) - 1) <= 1024, "value_limit")
    elif method == "replace":
        _need(2 <= len(args) <= 3 and type(args[0]) is type(args[1]) is str)
        count = text.count(args[0])
        if len(args) == 3:
            _need(type(args[2]) is int)
            if args[2] >= 0:
                count = min(count, args[2])
        _need(len(text) + (len(args[1]) - len(args[0])) * count <= 1024, "value_limit")
    return _METHODS[method](text, *args)


class _Return(Exception):
    pass


class _Case:
    def __init__(self, modules):
        self.modules = modules
        self.remaining = 16384
        self.depth = 0

    def spend(self, amount=1):
        self.remaining -= amount
        _need(self.remaining >= 0, "step_limit")

    def checked(self, value):
        if type(value) is range:
            _need(len(value) <= 256, "value_limit")
            for bound in (value.start, value.stop, value.step):
                _size(bound)
        else:
            self.spend(_size(value))
        return value

    def call(self, path, name, args):
        _need(path in self.modules and name in self.modules[path], "unknown_function")
        path, fn = self.modules[path][name]
        _need(self.depth < 16, "call_limit")
        _need(len(args) == len(fn.args.args), "wrong_arity")
        frame = {a.arg: x for a, x in zip(fn.args.args, args)}
        self.depth += 1
        try:
            self.block(path, frame, fn.body)
        except _Return as result:
            return result.args[0]
        finally:
            self.depth -= 1
        return None

    def block(self, path, frame, body):
        def value(n):
            return self.expr(path, frame, n)

        for n in body:
            self.spend()
            if isinstance(n, ast.Return):
                raise _Return(value(n.value))
            elif isinstance(n, ast.If):
                self.block(path, frame, n.body if value(n.test) else n.orelse)
            elif isinstance(n, ast.For):
                for item in value(n.iter):
                    self.spend()
                    frame[n.target.id] = item
                    self.block(path, frame, n.body)
                self.block(path, frame, n.orelse)
            elif isinstance(n, ast.Assign):
                frame[n.targets[0].id] = value(n.value)
            elif isinstance(n, ast.AugAssign):
                x = frame[n.target.id]
                _need(type(x) is not list)  # No mutation of shared references.
                frame[n.target.id] = self.checked(_binary(n.op, x, value(n.value)))
            else:
                _need(_doc(n))

    def expr(self, path, frame, n):
        self.spend()

        def value(node):
            return self.expr(path, frame, node)

        if n is None:
            return None
        if isinstance(n, ast.Name):
            return frame[n.id]
        if isinstance(n, ast.Constant):
            return n.value
        if isinstance(n, ast.List):
            return self.checked([value(x) for x in n.elts])
        if isinstance(n, ast.JoinedStr):
            return self.checked("".join(value(part) for part in n.values))
        if isinstance(n, ast.FormattedValue):
            part = value(n.value)
            _need(type(part) in (int, float, str, bool))
            spec = n.format_spec.values[0].value if n.format_spec else ""
            return self.checked(format(part, spec))
        if isinstance(n, ast.IfExp):
            return value(n.body if value(n.test) else n.orelse)
        if isinstance(n, ast.BoolOp):
            result = value(n.values[0])
            for operand in n.values[1:]:
                if bool(result) != isinstance(n.op, ast.And):
                    break
                result = value(operand)
            return result
        if isinstance(n, ast.Compare):
            x = value(n.left)
            for op, arg in zip(n.ops, n.comparators):
                y = value(arg)
                if not _COMPARE[type(op)](x, y):
                    return False
                x = y
            return True
        if isinstance(n, ast.BinOp):
            return self.checked(_binary(n.op, value(n.left), value(n.right)))
        if isinstance(n, ast.UnaryOp):
            return self.checked(_UNARY[type(n.op)](value(n.operand)))
        if isinstance(n, ast.Subscript):
            obj = value(n.value)
            index = n.slice
            if isinstance(index, ast.Slice):
                return self.checked(obj[slice(value(index.lower), value(index.upper), value(index.step))])
            return obj[value(index)]
        if isinstance(n, ast.Call):
            if isinstance(n.func, ast.Attribute):
                text = value(n.func.value)
                _need(type(text) is str)
                args = [value(x) for x in n.args]
                return self.checked(_text_call(text, n.func.attr, args))
            name = n.func.id
            args = [value(x) for x in n.args]
            if name in _BUILTINS:
                return self.checked(_BUILTINS[name](*args))
            return self.call(path, name, args)
        raise _Refused("unsupported")


def _run(modules, case):
    _need(type(case) is dict and case.keys() == {"file", "function", "args", "expected"}, "bad_case")
    _need(type(case["file"]) is str and type(case["function"]) is str
          and type(case["args"]) is list and len(case["args"]) <= 8, "bad_case")
    _size(case["args"])
    _size(case["expected"])
    actual = _Case(modules).call(case["file"], case["function"], case["args"])
    _size(actual)
    # A single very large value must not disconnect the checker for other cases.
    _need(len(json.dumps(actual, ensure_ascii=False, separators=(",", ":")).encode()) <= 2048,
          "result_limit")
    return actual, None if same(actual, case["expected"]) else "mismatch"


def verify(files, cases):
    """Return one zero-based result per supplied case. Invalid batches never pass."""
    if type(cases) is not list or not 1 <= len(cases) <= 64:
        return dict(passed=False, results=[])
    try:
        modules = _load(files)
        problem = None
    except _Refused as exc:
        problem = str(exc)
    except (SyntaxError, UnicodeError, ValueError, RecursionError, OverflowError):
        problem = "syntax"
    results = []
    for index, case in enumerate(cases):
        actual, error = None, problem
        if not error:
            try:
                actual, error = _run(modules, case)
            except _Refused as exc:
                error = str(exc)
            except (TypeError, LookupError, ValueError, ArithmeticError, RecursionError):
                error = "calculation"
        results.append(dict(index=index, ok=error is None, actual=actual, error=error))
    if problem is not None:
        return dict(passed=False, results=results, refusal=problem)
    return dict(passed=all(row["ok"] for row in results), results=results)
