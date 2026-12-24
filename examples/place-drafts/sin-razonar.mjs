// Solo cambia un campo de la petición: NaN apaga el razonamiento con reasoning_effort "none", que --thinking off no envía.
export default function (pi) {
  pi.on('before_provider_request', (e) => ({ ...e.payload, reasoning_effort: 'none' }))
}
