# ledger
Process banking commands from standard input, one per line (ignore blank lines). Accounts start to exist when first opened.
- `open NAME` : create account with balance 0. If it already exists print `error: NAME exists`.
- `deposit NAME AMOUNT` : add AMOUNT (a positive integer).
- `withdraw NAME AMOUNT` : subtract; if the balance would go negative print `error: insufficient funds in NAME` and change nothing.
- `transfer FROM TO AMOUNT` : move money; same insufficient-funds rule for FROM; the whole transfer is skipped on error.
- Any command mentioning an account that was never opened prints `error: no account NAME` (for transfer, check FROM first, then TO) and changes nothing.
- An AMOUNT that is not a positive integer prints `error: bad amount` (check this after account existence).
- Any other command, or a wrong number of words, prints `error: bad command`.
After all input, print every account as `NAME BALANCE`, sorted by name.
