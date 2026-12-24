import { _resetForTest as forgetConversations } from "../../assets/console/js/pages/chat/conversation-cache.js";

// Exercise the catalog path with saved aliases and their driver metadata.
export function withChatCatalog(test, api, config) {
  return (name, run) => test(name, async (context) => {
    // Tests reuse conversation keys with other contents, so none may start from what the last one showed.
    forgetConversations();
    const { componentsCatalog, tags } = api;
    api.componentsCatalog = async () => ({
      aliases: Object.entries(config.aliases).map(([name, alias]) => ({
        name, driver: config.connections[alias.connection]?.driver,
      })),
      combos: [],
      models: [], toolsets: [], places: [], presets: [],
    });
    api.tags = async () => ({ tags: {} });
    try {
      await run(context);
    } finally {
      Object.assign(api, { componentsCatalog, tags });
    }
  });
}
