export function dayKey(date = new Date()) {
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`;
}

export const civilDate = (day: string) => new Date(`${day}T00:00:00`);

export function moveDay(day: string, amount: number) {
  const date = civilDate(day);
  date.setDate(date.getDate() + amount);
  return dayKey(date);
}

export const monthKey = (day: string) => `${day.slice(0, 7)}-01`;

export function moveMonth(month: string, amount: number) {
  const date = civilDate(monthKey(month));
  date.setMonth(date.getMonth() + amount);
  return dayKey(date);
}

export function monthDays(month: string) {
  const first = monthKey(month);
  const lead = (civilDate(first).getDay() + 6) % 7;
  const last = civilDate(moveMonth(first, 1));
  last.setDate(0);
  const count = last.getDate();
  const start = moveDay(first, -lead);
  const length = 7 * Math.ceil((lead + count) / 7);
  return { start, end: moveDay(start, length), days: Array.from({ length }, (_, index) => moveDay(start, index)) };
}
