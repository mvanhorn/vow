import sys,re
class E(Exception):pass
class Z(Exception):pass
def run(s):
    toks=[]
    i=0
    while i<len(s):
        c=s[i]
        if c.isspace(): i+=1;continue
        if c.isdigit():
            j=i
            while j<len(s) and s[j].isdigit(): j+=1
            toks.append(int(s[i:j]));i=j;continue
        if c in '+-*/()': toks.append(c);i+=1;continue
        raise E()
    p=[0]
    def peek(): return toks[p[0]] if p[0]<len(toks) else None
    def nxt(): t=peek();p[0]+=1;return t
    def expr():
        v=term()
        while peek() in('+','-'):
            o=nxt();r=term();v=v+r if o=='+' else v-r
        return v
    def term():
        v=unary()
        while peek() in('*','/'):
            o=nxt();r=unary()
            if o=='*': v=v*r
            else:
                if r==0: raise Z()
                q=abs(v)//abs(r);v=q if (v>=0)==(r>=0) else -q
        return v
    def unary():
        if peek()=='-': nxt();return -unary()
        return atom()
    def atom():
        t=nxt()
        if isinstance(t,int): return t
        if t=='(':
            v=expr()
            if nxt()!=')': raise E()
            return v
        raise E()
    v=expr()
    if p[0]!=len(toks): raise E()
    return v
for l in sys.stdin.read().split('\n'):
    if not l.strip(): continue
    try: print(run(l))
    except Z: print('error: division by zero')
    except E: print('error: syntax')
