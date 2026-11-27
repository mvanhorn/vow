# exprcalc
Each non-blank line of standard input is an arithmetic expression over integers with `+ - * /`, unary minus, and parentheses. Whitespace may appear anywhere between tokens. Precedence: unary minus binds tightest, then `* /` (left associative), then `+ -` (left associative). `/` is integer division truncating toward zero.
For each line print the integer result, or `error: division by zero`, or `error: syntax` for any malformed input (unbalanced parentheses, missing operands, unknown characters, trailing tokens). All values fit in signed 64-bit integers.
