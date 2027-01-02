import { describe, expect, it } from 'vitest'
import {
  capabilityItems,
  generationDetails,
  isActiveModel,
  isDefaultModel,
  loraDetails,
  modelKey,
  modelParametersFrom,
  tokenLimitOrNull,
} from './model'

describe('model helpers', () => {
  it('supports catalog identifier and flag variants', () => {
    expect(modelKey({ modelKey: 'model-1' })).toBe('model-1')
    expect(isDefaultModel({ is_default: true })).toBe(true)
    expect(isActiveModel({})).toBe(true)
    expect(isActiveModel({ active: false })).toBe(false)
  })

  it('derives public capabilities', () => {
    const items = capabilityItems({
      context_length: 4096,
      architecture: { input_modalities: ['text'], output_modalities: ['text'] },
      supported_parameters: ['temperature'],
    })
    expect(items.map((item) => item.label)).toEqual(['Context', 'Input', 'Output', 'Parameters'])
  })

  it('provides modality modes and readable model metadata', () => {
    const items = capabilityItems({
      architecture: { input_modalities: 'text+image', output_modalities: ['audio'] },
    })
    expect(items.find((item) => item.kind === 'input').modes).toEqual(['text', 'image'])
    expect(items.find((item) => item.kind === 'output').modes).toEqual(['audio'])
    expect(generationDetails({ generationDefaults: { temperature: 0.7, topP: 1, topK: 40 } })).toEqual([
      'Temperature: 0.7', 'Top P: 1', 'Top K: 40',
    ])
    expect(loraDetails({ lora: { id: 'adapter', revision: 'main', path: null } })).toEqual([
      'ID: adapter', 'Revision: main',
    ])
  })

  it('validates model parameters and LoRA requirements', () => {
    expect(tokenLimitOrNull('')).toBeNull()
    expect(() => tokenLimitOrNull('0')).toThrow('positive integer')
    const parameters = modelParametersFrom({
      temperature: '0.7', topP: '1', topK: '40', maxCompletionTokens: '100',
      loraId: '', loraRevision: '', loraPath: '',
    })
    expect(parameters.generationDefaults.temperature).toBe(0.7)
    expect(parameters.lora).toBeNull()
    expect(() => modelParametersFrom({
      temperature: '', topP: '', topK: '', maxCompletionTokens: '',
      loraId: '', loraRevision: 'main', loraPath: '',
    })).toThrow('LoRA ID is required')
  })
})
