// A main makes the host map tests/ to this extension; its globalStorageUri locates the user home.
exports.activate = context => ({ globalStorageUri: context.globalStorageUri });
