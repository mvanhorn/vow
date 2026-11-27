# rpn
Each line of standard input is a Reverse Polish Notation expression of integers and the operators `+ - * /`, separated by single or multiple spaces. Integers may be negative (e.g. `-3`). For each non-empty line print one line:
- the integer result, where `/` is integer division truncating toward zero;
- `error: division by zero` if a division by zero happens;
- `error: malformed` if the expression has too few operands for an operator, leftover operands at the end, or a token that is neither an integer nor an operator.
Blank lines are skipped and produce no output. All intermediate values fit in a signed 64-bit integer.
