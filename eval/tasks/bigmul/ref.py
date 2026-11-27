import sys
for l in sys.stdin.read().split('\n'):
    if not l.strip(): continue
    a,o,b=l.split();a=int(a);b=int(b)
    print(a+b if o=='+' else a-b if o=='-' else a*b)
