import sys
for line in sys.stdin.read().split('\n'):
    toks=line.split()
    if not toks: continue
    st=[];out=None
    for t in toks:
        if t in '+-*/' and len(t)==1:
            if len(st)<2: out='error: malformed';break
            b=st.pop();a=st.pop()
            if t=='+':st.append(a+b)
            elif t=='-':st.append(a-b)
            elif t=='*':st.append(a*b)
            else:
                if b==0: out='error: division by zero';break
                q=abs(a)//abs(b)
                st.append(q if (a>=0)==(b>=0) else -q)
        else:
            try: st.append(int(t))
            except: out='error: malformed';break
    if out is None: out=str(st[0]) if len(st)==1 else 'error: malformed'
    print(out)
