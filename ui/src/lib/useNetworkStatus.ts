import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type NetworkStatus } from "../bindings";
import { describeError } from "./errors";
import { advanceSamples, type NetRates, type NetSample } from "./networkModel";
import { usePoll } from "./usePoll";

const POLL_MS = 2000;

/** Polls the network snapshot and derives per-adapter live rates from the byte counters. */
export function useNetworkStatus(enabled: boolean): {
  data: NetworkStatus | null;
  error: string | null;
  rates: Map<number, NetRates>;
  refresh: () => void;
} {
  const [data, setData] = useState<NetworkStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [rates, setRates] = useState<Map<number, NetRates>>(() => new Map());
  const prev = useRef(new Map<number, NetSample>());
  const ratesRef = useRef(new Map<number, NetRates>());
  const mounted = useRef(true);
  const inFlight = useRef(false);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const tick = useCallback(async () => {
    if (inFlight.current) return;
    inFlight.current = true;
    try {
      const s = await commands.networkStatus();
      if (!mounted.current) return;
      const at = performance.now();
      const { samples, rates: nextRates } = advanceSamples(prev.current, ratesRef.current, s.adapters, at);
      prev.current = samples;
      ratesRef.current = nextRates;
      setRates(nextRates);
      setData(s);
      setError(null);
    } catch (e) {
      if (mounted.current) setError(describeError(e));
    } finally {
      inFlight.current = false;
    }
  }, []);

  usePoll(tick, { enabled, intervalMs: POLL_MS, pauseWhenHidden: true, immediate: true });

  const refresh = useCallback(() => {
    void tick();
  }, [tick]);

  return { data, error, rates, refresh };
}
