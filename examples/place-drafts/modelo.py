"""Llamadas a un modelo configurado en Pi, sin herramientas ni contexto, dentro de los límites del plan."""

import fcntl
import json
import os
import re
import subprocess
import threading
import time

MODELO = os.environ["FICHAS_MODELO"]
PI = os.environ.get("FICHAS_PI", "pi")
# Las páginas no son de fiar. Nada del perfil del usuario ni del proyecto llega a la llamada.
AISLADO = (
    "--no-tools",
    "--no-extensions",
    "--no-mcp",
    "--no-skills",
    "--no-prompt-templates",
    "--no-context-files",
    "--no-themes",
    "--no-approve",
    "--no-session",
)
AQUI = os.path.dirname(os.path.abspath(__file__))
SIMULTANEAS = int(os.environ.get("FICHAS_SIMULTANEAS", "6"))
POR_MINUTO = int(os.environ.get("FICHAS_POR_MINUTO", "50"))
if min(SIMULTANEAS, POR_MINUTO) < 1:
    raise ValueError("Los límites deben ser positivos")
REGISTRO = os.environ.get("FICHAS_REGISTRO", os.path.join(AQUI, "llamadas.jsonl"))
TURNOS = os.path.expanduser("~/.cache/place-drafts/turnos")
os.makedirs(TURNOS, exist_ok=True)
_cerrojo = threading.Lock()


class SinRespuesta(Exception):
    pass


class SinSaldo(Exception):
    pass


class _Hueco:
    """Uno de los huecos de la clave. Son archivos con cerrojo: valen para todos los procesos a la vez."""

    def __enter__(self):
        while True:
            for n in range(SIMULTANEAS):
                f = open(f"{TURNOS}/{n}", "w")
                try:
                    fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    self.f = f
                    return
                except BlockingIOError:
                    f.close()
            time.sleep(0.1)

    def __exit__(self, *a):
        self.f.close()


def _espera_turno(aparta=0):
    """Reparte las salidas a POR_MINUTO entre todos los procesos. `aparta` retrasa a todos tras un 429."""
    with open(TURNOS + "/reloj", "a+") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        f.seek(0)
        t = max(time.time(), float(f.read() or 0))
        f.truncate(0)
        f.write(str(max(t, time.time() + aparta) if aparta else t + 60 / POR_MINUTO))
    if not aparta:
        time.sleep(max(0, t - time.time()))


def _apunta(**k):
    with _cerrojo, open(REGISTRO, "a") as f:
        f.write(json.dumps(k, ensure_ascii=False) + "\n")


def llama(sistema, mensaje, nivel, etapa, ident="", intentos=4):
    """Devuelve (texto, uso). El mensaje va por la entrada estándar, que se cierra: no se cuelga."""
    for n in range(intentos):
        llega = time.time()
        with _Hueco():
            _espera_turno()
            t0 = time.time()
            try:
                r = subprocess.run(
                    [
                        PI,
                        "-p",
                        "--mode",
                        "json",
                        *AISLADO,
                        "--model",
                        MODELO,
                        *(
                            [
                                "--thinking",
                                "off",
                                "-e",
                                os.path.join(AQUI, "sin-razonar.mjs"),
                            ]
                            if nivel == "none"
                            else ["--thinking", nivel]
                        ),
                        "--system-prompt",
                        sistema,
                    ],
                    input=mensaje,
                    capture_output=True,
                    check=False,
                    text=True,
                    timeout=300,
                    cwd="/",
                )
                salida, err = r.stdout, r.stderr
            except subprocess.TimeoutExpired:
                salida, err = "", "timeout 300 s"
        fin = None
        for l in salida.split("\n"):  # splitlines cortaría en U+2028
            if l.startswith('{"type":"agent_end"'):
                try:
                    fin = json.loads(l)
                except ValueError:
                    continue
        ms = [
            m for m in (fin or {}).get("messages", []) if m.get("role") == "assistant"
        ]
        m = ms[-1] if ms else {}
        u = {
            k: sum((x.get("usage") or {}).get(k) or 0 for x in ms)
            for k in ("input", "output", "reasoning", "cacheRead")
        }
        texto = "".join(
            c.get("text", "") for c in m.get("content", []) if c.get("type") == "text"
        ).strip()
        bien = m.get("stopReason") == "stop" and bool(texto)
        fallo = (
            ""
            if bien
            else next(
                (
                    k
                    for k in ("429", "402", "insufficient_balance", "timeout")
                    if k in str(m.get("errorMessage") or err)
                ),
                "respuesta no válida",
            )
        )
        _apunta(
            etapa=etapa,
            id=ident,
            nivel=nivel,
            ini=round(t0, 2),
            s=round(time.time() - t0, 2),
            espera=round(t0 - llega, 2),
            intento=n + 1,
            bien=bien,
            fallo=fallo,
            respuestas=len(ms),
            **u,
        )
        if bien:
            return texto, u
        if "402" in fallo or "insufficient_balance" in fallo:
            raise SinSaldo(fallo)
        if "429" in fallo:
            _espera_turno(20 * (n + 1))
        time.sleep(3 * (n + 1))
    raise SinRespuesta(f"{etapa} {ident}: {fallo}")


def saca_json(t):
    t = re.sub(r"^```(?:json)?\s*|\s*```$", "", t.strip())
    a = min([i for i in (t.find("{"), t.find("[")) if i >= 0], default=-1)
    if a < 0:
        raise ValueError("sin JSON")
    return json.JSONDecoder(strict=False).raw_decode(t[a:])[0]


def pide_json(sistema, mensaje, nivel, etapa, ident="", valida=None):
    """Una repetición si el JSON no vale o `valida(d)` devuelve un reparo. Devuelve (dato, reparo)."""
    reparo, d = "", None
    for n in range(2):
        t, _ = llama(
            sistema,
            mensaje
            + (
                f"\n\nTu respuesta anterior no valía: {reparo}. Responde otra vez, con el formato pedido."
                if n
                else ""
            ),
            nivel,
            etapa,
            ident,
        )
        try:
            d = saca_json(t)
            reparo = (valida(d) if valida else "") or ""
        except (ValueError, KeyError, TypeError, AttributeError) as e:
            d, reparo = None, f"el JSON no se puede leer ({str(e)[:80]})"
        if not reparo:
            break
    return d, reparo
