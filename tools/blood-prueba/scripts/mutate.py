"""Break real pages at random: mutate.py PAGESDIR OUTDIR COUNT SEED"""
import glob, os, random, re, sys
src, out, count, seed = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
rnd = random.Random(seed)
os.makedirs(out, exist_ok=True)
pages = sorted(glob.glob(src + "/*.html"))
extra = [b"<table>", b"</table>", b"<td>", b"<tr>", b"<p>", b"</p>", b"<a href=x>", b"</a>", b"<b>", b"</b>", b"<i>", b"</i>",
         b"<select>", b"<option>", b"<svg>", b"</svg>", b"<math>", b"<li>", b"</ul>", b"<ul>", b"<ol start=7>", b"</ol>", b"<pre>\n",
         b"</pre>", b"<code>", b"</code>", b"<!--", b"-->", b"<script>", b"</script>", b"<template>", b"</template>", b"&", b"&amp",
         b"&notit;", b"&#x80;", b"\0", b"\r", b"<h2>", b"</h3>", b"<form>", b"</form>", b"<button>", b"<caption>", b"<th>", b"<nobr>",
         b"<blockquote>", b"</blockquote>", b"</body>", b"</html>", b"<br/>", b"</br>", b"<input type=hidden>", b"`", b"~", b"*", b"|"]
for n in range(count):
    data = open(rnd.choice(pages), "rb").read()
    at = rnd.randrange(max(1, len(data) - 20000))
    parts = re.split(rb"(<[^>]*>)", data[at:at + rnd.randrange(500, 20000)])
    for _ in range(rnd.randrange(1, 40)):
        i = rnd.randrange(len(parts))
        op = rnd.randrange(4)
        if op == 0:
            parts[i] = b""
        elif op == 1:
            parts.insert(i, rnd.choice(extra))
        elif op == 2:
            j = rnd.randrange(len(parts))
            parts[i], parts[j] = parts[j], parts[i]
        else:
            parts[i] = parts[i][:rnd.randrange(len(parts[i]) + 1)]
    # Both programs read UTF-8; the cut may split a character.
    text = b"".join(parts).decode("utf-8", "ignore").encode()
    open(f"{out}/m{n:05}.html", "wb").write(text)
