import sys
T={('pay','created'):'paid',('ship','paid'):'shipped',('deliver','shipped'):'delivered',('cancel','created'):'cancelled',('cancel','paid'):'cancelled',('cancel','on_hold'):'cancelled',('return','delivered'):'returned',('hold','paid'):'on_hold',('release','on_hold'):'paid'}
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
    if e not in('pay','ship','deliver','cancel','return','hold','release'): print('error: bad line');continue
    if i not in o: print(f'error: no order {i}');continue
    s=o[i]
    if (e,s) not in T: print(f'error: cannot {e} {i} in {s}');continue
    if (e=='cancel' and s in('paid','on_hold')) or e=='return': ref.add(i)
    o[i]=T[(e,s)]
for i,s in o.items(): print(i,s+(' (refunded)' if i in ref else ''))
for st in 'created paid on_hold shipped delivered returned cancelled'.split():
    n=sum(1 for x in o.values() if x==st)
    if n: print(f'{st}: {n}')
print('refunds:',len(ref))
