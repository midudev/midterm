// En navegación privada puede fallar hasta el acceso a window.localStorage.
// Las preferencias siguen disponibles durante la sesión. Las claves de vinculación
// se gestionan por separado en IndexedDB, nunca se guardan en este mapa.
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
