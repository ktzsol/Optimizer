import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type EthernetSettings } from "../bindings";
import { describeError } from "./errors";

/** Reads the Ethernet driver settings once on mount and on refresh(). No polling: they only change when a tweak is applied. */
export function useEthernetSettings(): { data: EthernetSettings | null; error: string | null; refresh: () => void } {
  const [data, setData] = useState<EthernetSettings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const mounted = useRef(true);
  const inFlight = useRef(false);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const load = useCallback(async () => {
    if (inFlight.current) return;
    inFlight.current = true;
    try {
      const s = await commands.ethernetSettings();
      if (!mounted.current) return;
      setData(s);
      setError(null);
    } catch (e) {
      if (mounted.current) setError(describeError(e));
    } finally {
      inFlight.current = false;
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const refresh = useCallback(() => {
    void load();
  }, [load]);

  return { data, error, refresh };
}
