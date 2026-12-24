"""Separar el pasado del inmueble de los servicios que se le atribuyen hoy."""

import re

from sujeto import normal

USO = (
    r"(?:(?:is|remains|still is|continues to be) (?:today |currently |still |now )?(?:an? )?(?:active|working|functioning|operating|practising|in use|in operation)|(?:is|are) (?:still |currently |now )?used (?:as|for)|(?:remains|is) (?:a )?place of worship|"
    r"(?:continues to (?:host|hold|offer)|holds?|hosts?|offers?|celebrates?|provides?|conducts?) (?:regular |religious |daily |weekly |public |sunday )*(?:services?|mass(?:es)?|worship|prayers?|concerts?|events?|tours?)|(?:services?|mass(?:es)?|worship|prayers?) (?:are|is|continue|take place)|"
    r"(?:church|cathedral|mosque|synagogue|chapel|temple) (?:remains|is still) open|(?:still|currently|today) (?:a |an )?(?:church|synagogue|mosque|museum|cathedral)|"
    r"continua (?:celebrando|ofreciendo)|sigue (?:abiert[ao]|funcionando|celebrando|ofreciendo)|mantiene el culto|se oficia|se imparte culto|culto regular|religious services continue|abiert[oa] (?:al culto|a los fieles)|in regular use|is still (?:a|an)|is now used|is in active use|is operational|is a functioning|offers worship|continues to function|still in use|still used|weekly worship|regular worship|daily mass|"
    r"active (?:church|synagogue|mosque|temple|monastery|cathedral)|active parish|active congregation|parroquia activa|se mantiene abierto|se mantiene abierta|presta servicio|permanece en uso|da misa|se ofician misas|se sigue utilizando|aun se celebra|aun funciona|sigue siendo (?:una? )?(?:iglesia|museo|sinagoga|templo)|"
    r"(?:holds?|hosts?) (?:a |an )?(?:weekly |daily )?mass|open (?:to the public|for worship)|welcomes visitors|receives visitors|(?:still |currently |now )?(?:operates|functions|serves) as|(?:is|has been) (?:now |currently )?(?:home to|in use)|"
    r"(?:es|sigue siendo|permanece|continua|sigue|esta) (?:hoy |actualmente )?(?:un[a]? )?(?:lugar de culto|en (?:uso|activo|funcionamiento)|activ[ao]|abiert[ao] al publico)|"
    r"(?:mantiene|ofrece|celebra|acoge|alberga|organiza|hay|se celebran?) (?:aun |todavia )?(?:misas?|servicios religiosos|cultos?|oraciones|conciertos|eventos|visitas guiadas)|abiert[ao] al culto|(?:funciona|sirve|se utiliza|se usa|opera) (?:como|para)|recibe visitantes|"
    r"(?:church|temple|synagogue|mosque|museum|abbey|monastery|cathedral) (?:is )?(?:still )?(?:active|in use)|(?:iglesia|templo|sinagoga|mezquita|museo|abadia|monasterio|catedral) (?:en activo|activ[ao]|en uso|en funcionamiento))"
)


def actividad(en, es):
    for s in (en, es):
        t = normal(s)
        if re.search(r"\b" + USO + r"\b", t):
            return "actividad actual pendiente de prueba institucional vigente del mismo lugar"
    return ""
