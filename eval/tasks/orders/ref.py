import sys
T={('pay','created'):'paid',('ship','paid'):'shipped',('deliver','shipped'):'delivered',('cancel','created'):'cancelled',('cancel','paid'):'cancelled'}
o={};ref=set()
for l in sys.stdin.read().split('\n'):
    w=l.split()
    if not w: continue
    if len(w)!=2: print('error: bad line');continue
    e,i=w
    if e=='new':
        if i in o: print(f'error: {i} exists')
        else: o[i]='created'
        continue
    if e not in('pay','ship','deliver','cancel'): print('error: bad line');continue
    if i not in o: print(f'error: no order {i}');continue
    s=o[i]
    if (e,s) not in T: print(f'error: cannot {e} {i} in {s}');continue
    if e=='cancel' and s=='paid': ref.add(i)
    o[i]=T[(e,s)]
for i,s in o.items(): print(i,s+(' (refunded)' if i in ref else ''))
print('total delivered:',sum(1 for s in o.values() if s=='delivered'))
