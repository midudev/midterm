// In private browsing, even accessing window.localStorage can fail.
// Preferences remain available for the session. Pairing keys are managed
// separately in IndexedDB and are never stored in this map.
export function preferences(storage = () => self.localStorage) {
  const pending = new Map();
  return {
    get(key) {
      if (pending.has(key)) return pending.get(key);
      try {
        return storage().getItem(key);
      } catch {
        return null;
      }
    },
    set(key, value) {
      try {
        storage().setItem(key, value);
        pending.delete(key);
      } catch {
        pending.set(key, value);
      }
    },
    remove(key) {
      pending.delete(key);
      try {
        storage().removeItem(key);
        return true;
      } catch {
        return false;
      }
    },
    clear() {
      pending.clear();
      try {
        const store = storage();
        for (const key of Object.keys(store)) {
          if (key.startsWith("mt.")) store.removeItem(key);
        }
        return true;
      } catch {
        return false;
      }
    },
  };
}
