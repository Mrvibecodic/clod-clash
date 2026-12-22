import type { PaletteMode } from '@mui/material'
import { createContext, use } from 'react'

export interface NewYearPalette {
  hills: readonly [string, string, string]
  tree: string
  treeSnow: string
  snowCap: string
  capShadow: string
  moon: string
  sky: string
  wire: string
  house: string
  star: string
  spark: string
  sleigh: string
  trail: string
  bulbs: readonly string[]
  twilight?: string
}

const LIGHT: NewYearPalette = {
  hills: ['#E2E8F5', '#D0DAEF', '#BECBE8'],
  tree: '#5D74C4',
  treeSnow: '#FFFFFF',
  snowCap: '#FFFFFF',
  capShadow: 'rgba(46, 92, 200, 0.3)',
  moon: '#F4C96A',
  sky: 'rgba(90, 125, 240, 0.16)',
  wire: '#8D93A3',
  house: '#5D74C4',
  star: '#6A86F0',
  spark: '#E0A93A',
  sleigh: '#5D74C4',
  trail: '#E0A93A',
  bulbs: ['#F59E0B', '#EF4444', '#10B981', '#3B82F6'],
  twilight: '211, 221, 247',
}

const DARK: NewYearPalette = {
  hills: ['#141A26', '#1A2131', '#212A3D'],
  tree: '#0A0E16',
  treeSnow: '#C9D0E6',
  snowCap: '#EEF2FF',
  capShadow: 'rgba(20, 30, 80, 0.35)',
  moon: '#F3EBD2',
  sky: 'rgba(66, 135, 245, 0.1)',
  wire: '#9AA0AE',
  house: '#0A0E16',
  star: '#FFFFFF',
  spark: '#FFE9B8',
  sleigh: '#2E3A5E',
  trail: '#FFD98A',
  bulbs: ['#FFC86B', '#FF6B6B', '#6BE3A4', '#7FC8FF'],
}

export const newYearPalette = (mode: PaletteMode) =>
  mode === 'dark' ? DARK : LIGHT

export const NewYearContext = createContext<NewYearPalette | null>(null)

export const useNewYearPalette = () => use(NewYearContext)

export const SPARK =
  'M0 -5 C 0.6 -1.2 1.2 -0.6 5 0 C 1.2 0.6 0.6 1.2 0 5 C -0.6 1.2 -1.2 0.6 -5 0 C -1.2 -0.6 -0.6 -1.2 0 -5 Z'

export const tenths = (seconds: number) => Math.round(seconds * 10) / 10
