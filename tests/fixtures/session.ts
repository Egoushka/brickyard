// Decide whether a login token can still be used.
export function isTokenExpired(token: { exp: number }, now: number): boolean {
  return token.exp * 1000 <= now;
}

export const slugify = (title: string): string =>
  title.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");

export interface UserProfile {
  id: string;
  displayName: string;
}

export class RateLimiter {
  allow(key: string): boolean {
    return key.length > 0;
  }
}
