import sys,re,collections
ws=[w.lower() for w in re.findall(r'[A-Za-z]+',sys.stdin.read())]
c=collections.Counter(ws)
for w,n in sorted(c.items(),key=lambda x:(-x[1],x[0]))[:3]: print(w,n)
