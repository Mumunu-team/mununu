// The write master connected to the corrected write slave.

module axilite_write_system_fixed (
    input  logic clk,
    input  logic rst,
    input  logic start,     // the environment asks for a write
    input  logic stall      // the environment delays taking a response
);

    wire awvalid, awready, wvalid, wready, bvalid, bready;

    axilite_write_master master (.*);
    axilite_write_slave_fixed slave (.*);

endmodule
