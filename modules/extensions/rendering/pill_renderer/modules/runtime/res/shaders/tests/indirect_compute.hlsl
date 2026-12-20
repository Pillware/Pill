// Two steps that write the arguments of one indirect draw.

// Read by cs_arguments.
[[vk::binding(0, 0)]]
cbuffer Draw
{
    uint index_count;
    uint instance_count;
};

// Written by cs_arguments and cs_double.
[[vk::binding(1, 0)]]
RWStructuredBuffer<uint> arguments;

[shader("compute")]
[numthreads(1, 1, 1)]
void cs_arguments()
{
    arguments[0] = index_count;
    arguments[1] = instance_count;
}

[shader("compute")]
[numthreads(1, 1, 1)]
void cs_double()
{
    arguments[1] = arguments[1] * 2u;
}
