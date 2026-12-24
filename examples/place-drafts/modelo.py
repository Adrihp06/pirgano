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
# Caracteres de razonamiento a partir de los que una respuesta casi nunca llega a escribirse.
TOPE = int(os.environ.get("FICHAS_TOPE", "90000"))
if min(SIMULTANEAS, POR_MINUTO) < 1:
    raise ValueError("Los límites deben ser positivos")
REGISTRO = os.environ.get("FICHAS_REGISTRO", os.path.join(AQUI, "llamadas.jsonl"))
TURNOS = os.path.expanduser("~/.cache/place-drafts/turnos")
os.makedirs(TURNOS, exist_ok=True)
_cerrojo = threading.Lock()


class SinRespuesta(Exception):
    pass


class Agotada(SinRespuesta):
    """Se pasó de razonar. Quien llama puede pedir menos cosas a la vez."""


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


def _pregunta(orden, mensaje, tope):
    """Ejecuta el cliente y lee sus sucesos. Lo corta si pasa de `tope` caracteres de razonamiento."""
    vistos, lineas, fin = 0, [], ""
    with subprocess.Popen(
        orden,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        errors="replace",
        cwd="/",
    ) as p:
        reloj = threading.Timer(300, p.kill)
        reloj.start()

        def escribe():
            try:
                with p.stdin:
                    p.stdin.write(mensaje)
            except BrokenPipeError:
                pass

        hilos = [
            threading.Thread(target=escribe),
            threading.Thread(target=lambda: lineas.append(p.stderr.read())),
        ]
        for h in hilos:
            h.start()
        t0 = time.time()
        for l in p.stdout:
            if l.startswith('{"type":"agent_end"'):
                fin = l
            elif '"thinking_delta"' in l:
                try:
                    vistos += len(json.loads(l)["assistantMessageEvent"]["delta"])
                except (ValueError, KeyError):
                    continue
                if tope and vistos > tope:
                    p.kill()
                    break
        p.wait()
        reloj.cancel()
        for h in hilos:
            h.join()
    err = "".join(lineas)
    if not fin and time.time() - t0 >= 299:
        err = "timeout 300 s"
    return fin, err, vistos, bool(tope and vistos > tope)


def llama(
    sistema, mensaje, nivel, etapa, ident="", intentos=4, tope=TOPE, rescate=True
):
    """Devuelve (texto, uso). El mensaje va por la entrada estándar, que se cierra: no se cuelga.
    Una respuesta que se agota razonando se corta y, con `rescate`, se pide sin razonamiento."""
    for n in range(intentos):
        llega = time.time()
        with _Hueco():
            _espera_turno()
            t0 = time.time()
            salida, err, vistos, corte = _pregunta(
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
                mensaje,
                tope,
            )
        try:
            fin = json.loads(salida) if salida else {}
        except ValueError:
            fin = {}
        ms = [m for m in fin.get("messages", []) if m.get("role") == "assistant"]
        m = ms[-1] if ms else {}
        u = {
            k: sum((x.get("usage") or {}).get(k) or 0 for x in ms)
            for k in ("input", "output", "reasoning", "cacheRead")
        }
        if (
            corte
        ):  # El cliente no llega a dar la cuenta. Se estima a 3,5 caracteres por token.
            u["input"] = len(sistema + mensaje) * 2 // 7
            u["output"] = u["reasoning"] = vistos * 2 // 7
        texto = "".join(
            c.get("text", "") for c in m.get("content", []) if c.get("type") == "text"
        ).strip()
        bien = m.get("stopReason") == "stop" and bool(texto)
        agotada = corte or (not bien and u["output"] and u["output"] == u["reasoning"])
        fallo = (
            ""
            if bien
            else "agotada razonando"
            if agotada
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
        if agotada:
            if nivel == "none":
                break
            if not rescate:
                raise Agotada(f"{etapa} {ident}: {fallo}")
            nivel = "none"
            continue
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


def pide_json(sistema, mensaje, nivel, etapa, ident="", valida=None, rescate=True):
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
            rescate=rescate,
        )
        try:
            d = saca_json(t)
            reparo = (valida(d) if valida else "") or ""
        except (ValueError, KeyError, TypeError, AttributeError) as e:
            d, reparo = None, f"el JSON no se puede leer ({str(e)[:80]})"
        if not reparo:
            break
    return d, reparo
