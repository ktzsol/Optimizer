import { useCallback, useEffect, useRef } from "react";

/**
 * Sequence guard for async loaders. `const current = begin();` at the start of a load, then
 * `if (!current()) return;` after each await: it is false once a later `begin()` ran or the
 * component unmounted.
 */
export function useLatestRequest(): () => () => boolean {
  const seq = useRef(0);
  useEffect(() => {
    return () => {
      seq.current += 1;
    };
  }, []);
  return useCallback(() => {
    const mine = ++seq.current;
    return () => seq.current === mine;
  }, []);
}
