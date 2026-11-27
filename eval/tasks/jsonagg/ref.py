import sys,json
from decimal import Decimal,ROUND_HALF_UP
try:
    d=json.loads(sys.stdin.read())
    assert isinstance(d,dict) and isinstance(d['orders'],list)
    cust={};sku={}
    for o in d['orders']:
        assert isinstance(o,dict)
        for k in('id','customer','status'): assert isinstance(o[k],str)
        assert o['status'] in('created','paid','cancelled')
        assert isinstance(o['items'],list)
        c=cust.setdefault(o['customer'],[0,0.0]);c[0]+=1
        for it in o['items']:
            assert isinstance(it,dict) and isinstance(it['sku'],str)
            q=it['qty'];p=it['price']
            assert isinstance(q,int) and not isinstance(q,bool) and q>=0
            assert isinstance(p,(int,float)) and not isinstance(p,bool) and p>=0
            if o['status']!='cancelled':
                c[1]+=q*p;sku[it['sku']]=sku.get(it['sku'],0)+q
except Exception:
    print('error: invalid input');sys.exit(0)
for n in sorted(cust):
    t=Decimal(repr(cust[n][1])).quantize(Decimal('0.01'),ROUND_HALF_UP)
    print(f"{n}: {cust[n][0]} orders, total {t}")
if sku:
    s=sorted(sku.items(),key=lambda x:(-x[1],x[0]))[0]; print(f"top sku: {s[0]} ({s[1]})")
else: print('top sku: none')
