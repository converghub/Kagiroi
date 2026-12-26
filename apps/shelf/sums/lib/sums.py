"""What a line of sums comes to."""
import ast
import operator

SIGNS = str.maketrans({"×": "*", "÷": "/", "−": "-", "＋": "+", "（": "(", "）": ")", "　": " ", ",": ""})
DO = {ast.Add: operator.add, ast.Sub: operator.sub, ast.Mult: operator.mul, ast.Div: operator.truediv,
      ast.USub: operator.neg, ast.UAdd: operator.pos}


def reckon(line):
    """The value of `line`, or None while it is no whole sum."""
    text = line.translate(SIGNS).replace("%", "/100").strip()
    if not text or len(text) > 200:
        return None
    try:
        value = _value(ast.parse(text, mode="eval").body)
        return value if abs(value) < 1e15 else None
    except (SyntaxError, ValueError, ArithmeticError, RecursionError):
        return None


def _value(part):
    if isinstance(part, ast.Constant) and type(part.value) in (int, float):
        return part.value
    if isinstance(part, ast.BinOp) and type(part.op) in DO:
        return DO[type(part.op)](_value(part.left), _value(part.right))
    if isinstance(part, ast.UnaryOp) and type(part.op) in DO:
        return DO[type(part.op)](_value(part.operand))
    raise ValueError


def shown(value):
    """`value` as a person writes it: 0.1 + 0.2 is 0.3."""
    text = f"{value:.12g}"
    if "e" in text:
        text = f"{value:.12f}".rstrip("0").rstrip(".")
    return text if text not in ("-0", "") else "0"
