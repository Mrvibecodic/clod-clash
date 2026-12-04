export const newYearDecorOn = (
  verge: IVergeConfig | null | undefined,
  now: number,
) => {
  if (!verge || verge.enable_new_year_decor === false) return false
  const month = new Date(now).getMonth()
  return month === 11 || month === 0
}
