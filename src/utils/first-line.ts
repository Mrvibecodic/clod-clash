/** Первая непустая строка текста без пробелов по краям. */
export const firstLine = (text: string) =>
  text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find(Boolean) ?? ''
