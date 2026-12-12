"""Small parallel query set. Each intent has the same evidence rule across six languages."""
import hashlib

LANGS = ("en", "es", "it", "fr", "de", "pt")
# category | evidence | reference domains | one query per language
_DATA = r"""
fact|canberra|australia.gov.au,wikipedia.org|What is the capital of Australia?|¿Cuál es la capital de Australia?|Qual è la capitale dell'Australia?|Quelle est la capitale de l'Australie ?|Was ist die Hauptstadt von Australien?|Qual é a capital da Austrália?
fact|1989|berlin.de,wikipedia.org|When did the Berlin Wall fall?|¿Cuándo cayó el muro de Berlín?|Quando è caduto il muro di Berlino?|Quand le mur de Berlin est-il tombé ?|Wann fiel die Berliner Mauer?|Quando caiu o Muro de Berlim?
science|299[ .,'’]?792[ .,'’]?458|bipm.org,nist.gov,wikipedia.org|Exact speed of light in vacuum|Velocidad exacta de la luz en el vacío|Velocità esatta della luce nel vuoto|Vitesse exacte de la lumière dans le vide|Exakte Lichtgeschwindigkeit im Vakuum|Velocidade exata da luz no vácuo
science|206|wikipedia.org,medlineplus.gov|How many bones are in an adult human body?|¿Cuántos huesos tiene el cuerpo humano adulto?|Quante ossa ha il corpo umano adulto?|Combien d'os compte le corps humain adulte ?|Wie viele Knochen hat ein erwachsener Mensch?|Quantos ossos tem o corpo humano adulto?
tech|6379|redis.io|Default port for Redis|Puerto predeterminado de Redis|Porta predefinita di Redis|Port par défaut de Redis|Standardport von Redis|Porta padrão do Redis
tech|git reset --soft|git-scm.com|Git undo last commit keeping changes staged|Git deshacer el último commit conservando los cambios preparados|Git annullare l'ultimo commit mantenendo le modifiche nell'indice|Git annuler le dernier commit en gardant les modifications indexées|Git letzten Commit rückgängig machen und Änderungen im Index behalten|Git desfazer o último commit mantendo as alterações no índice
tech|asyncio\.gather|docs.python.org|Python asyncio collect results of concurrent tasks|Python asyncio recoger resultados de tareas concurrentes|Python asyncio raccogliere i risultati di attività concorrenti|Python asyncio récupérer les résultats de tâches concurrentes|Python asyncio Ergebnisse gleichzeitiger Aufgaben sammeln|Python asyncio coletar resultados de tarefas concorrentes
travel|1889|toureiffel.paris,wikipedia.org|When was the Eiffel Tower inaugurated?|¿Cuándo se inauguró la Torre Eiffel?|Quando è stata inaugurata la Torre Eiffel?|Quand la tour Eiffel a-t-elle été inaugurée ?|Wann wurde der Eiffelturm eröffnet?|Quando foi inaugurada a Torre Eiffel?
travel|1984|unesco.org,wikipedia.org|When was the Alhambra listed as World Heritage?|¿Cuándo se declaró la Alhambra Patrimonio de la Humanidad?|Quando è stata dichiarata l'Alhambra patrimonio mondiale?|Quand l'Alhambra a-t-elle été inscrite au patrimoine mondial ?|Seit wann ist die Alhambra Weltkulturerbe?|Quando a Alhambra foi declarada Patrimônio Mundial?
product|90\s*hz|steamdeck.com,steampowered.com|Steam Deck OLED screen refresh rate|Frecuencia de refresco de la pantalla Steam Deck OLED|Frequenza di aggiornamento dello schermo Steam Deck OLED|Fréquence de rafraîchissement de l'écran Steam Deck OLED|Bildwiederholfrequenz des Steam Deck OLED Displays|Taxa de atualização da tela do Steam Deck OLED
"""


def queries():
    rows = []
    for n, line in enumerate(_DATA.strip().splitlines(), 1):
        cat, evidence, domains, *texts = line.split("|")
        for lang, query in zip(LANGS, texts, strict=True):
            rows.append(dict(id=f"multi{n:02}-{lang}", intent=n, cat=cat, lang=lang,
                             evidence=[evidence], domains=domains.split(","), query=query, fresh=False))
    return rows


def set_hash():
    return hashlib.sha256(_DATA.encode()).hexdigest()[:12]
