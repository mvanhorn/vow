import sys
from collections import OrderedDict
L=[l for l in sys.stdin.read().split('\n') if l.strip()]
cap=int(L[0].split()[1]);c=OrderedDict()
for l in L[1:]:
    w=l.split()
    if w[0]=='put' and len(w)==3:
        k,v=w[1],w[2]
        if k in c: c.move_to_end(k)
        elif len(c)>=cap:
            e=next(iter(c));del c[e];print('evict',e)
        c[k]=v
    elif w[0]=='get' and len(w)==2:
        if w[1] in c: c.move_to_end(w[1]);print(c[w[1]])
        else: print('miss')
    elif w[0]=='del' and len(w)==2:
        if w[1] in c: del c[w[1]];print('deleted',w[1])
        else: print('miss')
    elif w==['dump']: print(' '.join(reversed(list(c))))
    else: print('error: bad command')
