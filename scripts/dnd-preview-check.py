"""Pixel oracle for a tab-only 50%-opacity cursor over a known compositor background."""

def verify_preview(pixel, background, origin, tab_colour, size):
    x,y=origin
    width,height=size
    changed=[]
    for row in range(y,min(y+220,height)):
        for col in range(x,min(x+320,width)):
            if pixel(col,row) != background(col,row):
                changed.append((col-x,row-y))
    assert changed, 'tab proxy is invisible'
    right=max(p[0] for p in changed)+1
    bottom=max(p[1] for p in changed)+1
    assert 30 <= right <= 256 and 12 <= bottom <= 64, (right,bottom,'proxy must contain only the tab')
    assert len(changed)>300, 'an ordinary arrow cannot satisfy the tab preview check'
    actual=pixel(x+10,y+bottom-5)
    behind=background(x+10,y+bottom-5)
    alpha=128/255
    simple=tuple(round(a*alpha+b*(1-alpha)) for a,b in zip(tab_colour,behind))
    def decode(n):
        v=n/255
        return v/12.92 if v<=.04045 else ((v+.055)/1.055)**2.4
    def encode(v):
        return round(255*(12.92*v if v<=.0031308 else 1.055*v**(1/2.4)-.055))
    linear=tuple(encode(decode(a)*alpha+decode(b)*(1-alpha)) for a,b in zip(tab_colour,behind))
    assert any(all(abs(a-b)<=3 for a,b in zip(actual,expected)) for expected in [simple,linear]), dict(actual=actual,tab=tab_colour,background=behind,expected=[simple,linear])
    return dict(width=right,height=bottom,alpha=128,pixel=actual,background=behind,tab=tab_colour)
