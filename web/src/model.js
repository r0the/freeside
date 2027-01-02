import { formatTokens } from './format'

export function modelKey(model) {
  return model?.key || model?.modelKey || model?.id || ''
}

export function modelName(model) {
  return model?.name || model?.id || modelKey(model) || 'Unnamed model'
}

export function isDefaultModel(model) {
  return Boolean(model?.default || model?.is_default || model?.isDefault)
}

export function isActiveModel(model) {
  // Older backends did not expose the flag; their models are active by default.
  return model?.active !== false && model?.isActive !== false && model?.is_active !== false
}

export function capabilityItems(model) {
  const stored = model.capabilities && typeof model.capabilities === 'object' ? model.capabilities : {}
  const architecture = model.architecture && typeof model.architecture === 'object' ? model.architecture : {}
  const reasoning = model.reasoning ?? stored.reasoning ?? null
  const modalityParts = String(architecture.modality || '').split('->')
  const inputModalities = architecture.input_modalities || stored.inputModalities || stored.input_modalities
    || (modalityParts[0] ? modalityParts[0].split('+') : [])
  const outputModalities = architecture.output_modalities
    || (modalityParts[1] ? modalityParts[1].split('+') : [])
  const contextLength = model.context_length ?? model.top_provider?.context_length
    ?? stored.contextLength ?? stored.context_length
  const maxCompletionTokens = model.top_provider?.max_completion_tokens ?? model.maxCompletionTokens
  const items = []
  const add = (kind, label, value) => {
    if (value !== undefined && value !== null && value !== '' && (!Array.isArray(value) || value.length)) {
      items.push({ kind, label, value: Array.isArray(value) ? value.join(', ') : String(value) })
    }
  }

  add('context', 'Context', contextLength == null ? null : `${formatTokens(contextLength)} tokens`)
  add('input', 'Input', inputModalities.length ? inputModalities.join(' + ') : null)
  add('output', 'Output', outputModalities.length ? outputModalities.join(' + ') : null)

  if (reasoning && typeof reasoning === 'object') {
    const parts = []
    if (reasoning.mandatory) parts.push('Mandatory')
    if (reasoning.default_enabled ?? reasoning.defaultEnabled) parts.push('Default on')
    const efforts = reasoning.supported_efforts || reasoning.supportedEfforts || []
    if (efforts.length) parts.push(`Efforts: ${efforts.join(', ')}`)
    const defaultEffort = reasoning.default_effort || reasoning.defaultEffort
    if (defaultEffort) parts.push(`Default effort: ${defaultEffort}`)
    add('reasoning', 'Reasoning', parts.length ? parts.join(' · ') : 'Available')
  }
  add('parameters', 'Parameters', model.supported_parameters || [])
  add('completion', 'Max completion', maxCompletionTokens == null ? null : `${formatTokens(maxCompletionTokens)} tokens`)
  return items
}

export function numberOrNull(value) {
  if (String(value).trim() === '') return null
  const number = Number(value)
  if (!Number.isFinite(number)) throw new Error('Generation values must be numbers.')
  return number
}

export function tokenLimitOrNull(value) {
  if (String(value).trim() === '') return null
  const number = Number(value)
  if (!Number.isInteger(number) || number < 1) throw new Error('Max completion tokens must be a positive integer.')
  return number
}

export function modelParametersFrom(form) {
  const lora = {
    id: form.loraId.trim(),
    revision: form.loraRevision.trim() || null,
    path: form.loraPath.trim() || null,
  }
  const hasLora = Object.values(lora).some(Boolean)
  if (hasLora && !lora.id) throw new Error('LoRA ID is required when LoRA fields are set.')
  return {
    generationDefaults: {
      temperature: numberOrNull(form.temperature),
      topP: numberOrNull(form.topP),
      topK: numberOrNull(form.topK),
    },
    lora: hasLora ? lora : null,
    maxCompletionTokens: tokenLimitOrNull(form.maxCompletionTokens),
  }
}
